//! Clipboard for `--e2e-dir`: the real clipboard engine, fed from files in
//! that directory instead of the Windows clipboard.
//!
//! `offer-text`, `offer-utf16`, `offer-octet`, `offer-dibv5`, `offer-html`
//! and the children of `offer-files/` are offered to the server. A remote
//! offer is written to `recv-text`/`recv-utf16`, `recv-octet`,
//! `recv-png`/`recv-dibv5`, `recv-html` or `recv-files/` and is not placed
//! on the Windows clipboard. `scripts/e2e.ps1` owns the directory.

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

use gliff_proto::ClipboardFile;
use gliff_proto::clipboard::TEXT_MIME;
use gliff_proto::clipboard::forwardable_mimes;
use gliff_proto::clipboard::is_text_mime;
use gliff_transport::clipboard::files::LocalFiles;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use crate::clip_engine::Command;
use crate::clip_files::list_files;
use crate::clip_formats::HTML_MIME;
use crate::clip_formats::PNG_MIME;
use crate::clip_formats::cf_html_to_fragment;
use crate::clip_formats::dib_to_png;
use crate::clip_formats::html_to_cf_html;
use crate::clip_formats::png_to_dibv5;
use crate::clip_formats::utf8_to_utf16_nul;
use crate::clip_formats::utf16_to_utf8_lf;
use crate::clip_link::EngineIn;
use crate::clip_link::Host;
use crate::clip_log::Cause;
use crate::clip_log::RevokeWhy;
use crate::e2e_report::sha256_hex;
use crate::e2e_report::write_atomic;

const OCTET_MIME: &str = "application/octet-stream";
const FETCH_WAIT: Duration = Duration::from_secs(30);

/// What the directory currently asks to offer.
#[derive(Debug)]
pub struct Prepared {
    pub fingerprint: String,
    pub mime_types: Vec<String>,
    pub files: LocalFiles,
    pub text: Option<Vec<u8>>,
    pub utf16: Option<Vec<u8>>,
    pub octet: Option<Vec<u8>>,
    pub dibv5: Option<Vec<u8>>,
    pub html: Option<Vec<u8>>,
}

/// Reads the offer files. `Ok(None)` when the directory offers nothing.
/// `Err` is a file list that could not be walked; the text names the cause.
pub fn prepare(dir: &Path) -> Result<Option<Prepared>, String> {
    let text = read_optional(&dir.join("offer-text"))?;
    let utf16 = read_optional(&dir.join("offer-utf16"))?;
    let octet = read_optional(&dir.join("offer-octet"))?;
    let dibv5 = read_optional(&dir.join("offer-dibv5"))?;
    let html = read_optional(&dir.join("offer-html"))?;
    let files = load_files(&dir.join("offer-files"))?;
    if text.is_none()
        && utf16.is_none()
        && octet.is_none()
        && dibv5.is_none()
        && html.is_none()
        && files.entries.is_empty()
    {
        return Ok(None);
    }
    let mut raw = Vec::new();
    if text.is_some() || utf16.is_some() {
        raw.push("text/plain".to_owned());
    }
    if octet.is_some() {
        raw.push(OCTET_MIME.to_owned());
    }
    if dibv5.is_some() {
        raw.push(PNG_MIME.to_owned());
    }
    if html.is_some() {
        raw.push(HTML_MIME.to_owned());
    }
    let mime_types = forwardable_mimes(&raw);
    let fingerprint = fingerprint(&text, &utf16, &octet, &dibv5, &html, &files);
    Ok(Some(Prepared {
        fingerprint,
        mime_types,
        files,
        text,
        utf16,
        octet,
        dibv5,
        html,
    }))
}

/// The bytes to answer a `ReadLocal` for `mime`.
pub fn answer(text: Option<&[u8]>, octet: Option<&[u8]>, mime: &str) -> Result<Vec<u8>, Cause> {
    answer_all(text, None, octet, None, None, mime)
}

/// The bytes to answer a `ReadLocal` for `mime`, including format-converted
/// Windows clipboard payloads (`offer-utf16`, `offer-dibv5`, `offer-html`).
pub fn answer_all(
    text: Option<&[u8]>,
    utf16: Option<&[u8]>,
    octet: Option<&[u8]>,
    dibv5: Option<&[u8]>,
    html: Option<&[u8]>,
    mime: &str,
) -> Result<Vec<u8>, Cause> {
    if is_text_mime(mime) {
        if let Some(bytes) = text {
            return Ok(bytes.to_vec());
        }
        if let Some(bytes) = utf16 {
            return Ok(utf16_to_utf8_lf(bytes).into_bytes());
        }
        return Err(Cause::NotOffered);
    }
    if mime == OCTET_MIME {
        return octet.map(<[u8]>::to_vec).ok_or(Cause::NotOffered);
    }
    if mime == PNG_MIME {
        let raw = dibv5.ok_or(Cause::NotOffered)?;
        return dib_to_png(raw).map_err(|error| Cause::of_convert(&error));
    }
    if mime == HTML_MIME {
        let raw = html.ok_or(Cause::NotOffered)?;
        return Ok(cf_html_to_fragment(raw));
    }
    Err(Cause::NotOffered)
}

/// Copies each top-level path into `dir/recv-files`, replacing that folder.
pub fn store_files(dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
    let root = dir.join("recv-files");
    if root.exists() {
        std::fs::remove_dir_all(&root)?;
    }
    std::fs::create_dir_all(&root)?;
    for path in paths {
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file offer has no name"))?;
        copy_rec(path, &root.join(name))?;
    }
    Ok(())
}

/// The running file bridge.
pub struct E2eClip {
    stop: Arc<AtomicBool>,
    force: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl E2eClip {
    /// Starts the bridge on the hub's command channel. The returned host is
    /// what the hub delivers engine events to.
    pub fn start(
        dir: PathBuf,
        input: UnboundedSender<EngineIn>,
    ) -> io::Result<(Self, Arc<dyn Host>)> {
        std::fs::create_dir_all(&dir)?;
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let force = Arc::new(AtomicBool::new(true));
        let host: Arc<dyn Host> = Arc::new(BridgeHost { tx });
        let flag = Arc::clone(&stop);
        let kick = Arc::clone(&force);
        let thread = std::thread::Builder::new()
            .name("gliff-e2e-clip".to_owned())
            .spawn(move || run(dir, input, rx, flag, kick))?;
        Ok((
            Self {
                stop,
                force,
                thread: Some(thread),
            },
            host,
        ))
    }

    /// Offers the directory again. The session calls this when a tab is shown.
    pub fn rescan_fn(&self) -> impl Fn() + Send + 'static {
        let force = Arc::clone(&self.force);
        move || {
            force.store(true, Ordering::Release);
        }
    }

    /// Asks the bridge to leave and waits for it.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for E2eClip {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct BridgeHost {
    tx: std::sync::mpsc::Sender<HostEventKind>,
}

impl Host for BridgeHost {
    fn event(&self, event: crate::clip_engine::HostEvent) {
        let _ = self.tx.send(HostEventKind::from(event));
    }
}

/// A host event the bridge can answer. `ReadLocal`'s oneshot cannot be
/// named in a simpler alias, so the conversion keeps the reply.
enum HostEventKind {
    Remote {
        serial: u32,
        mime_types: Vec<String>,
        files: Vec<ClipboardFile>,
    },
    Read {
        mime_type: String,
        generation: u64,
        reply: oneshot::Sender<Result<Vec<u8>, Cause>>,
    },
    Transfer,
}

impl From<crate::clip_engine::HostEvent> for HostEventKind {
    fn from(event: crate::clip_engine::HostEvent) -> Self {
        match event {
            crate::clip_engine::HostEvent::RemoteOffer {
                serial,
                mime_types,
                files,
            } => Self::Remote {
                serial,
                mime_types,
                files,
            },
            crate::clip_engine::HostEvent::ReadLocal {
                mime_type,
                generation,
                reply,
            } => Self::Read {
                mime_type,
                generation,
                reply,
            },
            crate::clip_engine::HostEvent::Transfer { .. } => Self::Transfer,
        }
    }
}

struct Current {
    generation: u64,
    text: Option<Vec<u8>>,
    utf16: Option<Vec<u8>>,
    octet: Option<Vec<u8>>,
    dibv5: Option<Vec<u8>>,
    html: Option<Vec<u8>>,
}

struct Loop {
    dir: PathBuf,
    input: UnboundedSender<EngineIn>,
    stop: Arc<AtomicBool>,
    fingerprint: String,
    generation: u64,
    current: Option<Current>,
    offered: bool,
    last_error: String,
    /// Remote offers that arrived while a fetch was waiting. Reads are
    /// answered immediately so a server request cannot stall that wait.
    deferred: VecDeque<HostEventKind>,
}

impl Loop {
    fn on_event(
        &mut self,
        event: HostEventKind,
        events: &std::sync::mpsc::Receiver<HostEventKind>,
    ) {
        self.handle(event, events);
        self.drain_deferred(events);
    }

    fn drain_deferred(&mut self, events: &std::sync::mpsc::Receiver<HostEventKind>) {
        while let Some(event) = self.deferred.pop_front() {
            self.handle(event, events);
        }
    }

    fn handle(&mut self, event: HostEventKind, events: &std::sync::mpsc::Receiver<HostEventKind>) {
        match event {
            HostEventKind::Read {
                mime_type,
                generation,
                reply,
            } => self.answer_read(mime_type, generation, reply),
            HostEventKind::Remote {
                serial,
                mime_types,
                files,
            } => {
                if serial == 0 {
                    return;
                }
                let _ = self
                    .input
                    .send(EngineIn::Command(Command::SawServerOffer(serial)));
                if mime_types.is_empty() && files.is_empty() {
                    return;
                }
                self.take_remote(serial, &mime_types, &files, events);
            }
            HostEventKind::Transfer => {}
        }
    }

    fn answer_read(
        &self,
        mime_type: String,
        generation: u64,
        reply: oneshot::Sender<Result<Vec<u8>, Cause>>,
    ) {
        let result = match &self.current {
            Some(current) if current.generation == generation => answer_all(
                current.text.as_deref(),
                current.utf16.as_deref(),
                current.octet.as_deref(),
                current.dibv5.as_deref(),
                current.html.as_deref(),
                &mime_type,
            ),
            Some(_) => Err(Cause::ClipboardChanged),
            None => Err(Cause::NoOffer),
        };
        let _ = reply.send(result);
    }

    fn take_remote(
        &mut self,
        serial: u32,
        mime_types: &[String],
        files: &[ClipboardFile],
        events: &std::sync::mpsc::Receiver<HostEventKind>,
    ) {
        if let Some(mime) = pick_text(mime_types) {
            self.fetch_mime(serial, &mime, "recv-text", events);
        }
        if mime_types.iter().any(|mime| mime == OCTET_MIME) {
            self.fetch_mime(serial, OCTET_MIME, "recv-octet", events);
        }
        if mime_types.iter().any(|mime| mime == PNG_MIME) {
            self.fetch_mime(serial, PNG_MIME, "recv-dibv5", events);
        }
        if mime_types.iter().any(|mime| mime == HTML_MIME) {
            self.fetch_mime(serial, HTML_MIME, "recv-html", events);
        }
        if !files.is_empty() {
            self.fetch_files(serial, events);
        }
    }

    fn fetch_mime(
        &mut self,
        serial: u32,
        mime: &str,
        name: &str,
        events: &std::sync::mpsc::Receiver<HostEventKind>,
    ) {
        let (tx, rx) = oneshot::channel();
        if self
            .input
            .send(EngineIn::Command(Command::FetchMime {
                mime_type: mime.to_owned(),
                serial,
                result: tx,
            }))
            .is_err()
        {
            return;
        }
        let Some(result) = self.wait_reply(events, rx) else {
            return;
        };
        match result {
            Ok(bytes) if self.echoes(name, &bytes) => {}
            Ok(bytes) => {
                self.store_received(name, &bytes);
            }
            Err(cause) => {
                let _ = write_atomic(
                    &self.dir.join("recv-error"),
                    format!("{cause:?}\n").as_bytes(),
                );
            }
        }
    }

    fn store_received(&self, name: &str, bytes: &[u8]) {
        match name {
            "recv-text" => {
                let _ = std::fs::remove_file(self.dir.join("recv-error"));
                let _ = write_atomic(&self.dir.join("recv-text"), bytes);
                let _ = write_atomic(&self.dir.join("recv-utf16"), &utf8_to_utf16_nul(bytes));
            }
            "recv-dibv5" => match png_to_dibv5(bytes) {
                Ok(dib) => {
                    let _ = std::fs::remove_file(self.dir.join("recv-error"));
                    let _ = write_atomic(&self.dir.join("recv-png"), bytes);
                    let _ = write_atomic(&self.dir.join("recv-dibv5"), &dib);
                }
                Err(error) => {
                    let _ = write_atomic(
                        &self.dir.join("recv-error"),
                        format!("dibv5: {error}\n").as_bytes(),
                    );
                }
            },
            "recv-html" => {
                let _ = std::fs::remove_file(self.dir.join("recv-error"));
                let _ = write_atomic(&self.dir.join("recv-html"), &html_to_cf_html(bytes));
            }
            _ => {
                let _ = std::fs::remove_file(self.dir.join("recv-error"));
                let _ = write_atomic(&self.dir.join(name), bytes);
            }
        }
    }

    /// True when `bytes` are the body this bridge currently offers under `name`.
    fn echoes(&self, name: &str, bytes: &[u8]) -> bool {
        let Some(current) = &self.current else {
            return false;
        };
        match name {
            "recv-text" => {
                current
                    .text
                    .as_deref()
                    .is_some_and(|offered| offered == bytes)
                    || current
                        .utf16
                        .as_deref()
                        .is_some_and(|offered| utf16_to_utf8_lf(offered).as_bytes() == bytes)
            }
            "recv-octet" => current
                .octet
                .as_deref()
                .is_some_and(|offered| offered == bytes),
            "recv-dibv5" => current
                .dibv5
                .as_deref()
                .is_some_and(|offered| dib_to_png(offered).is_ok_and(|png| png == bytes)),
            "recv-html" => current
                .html
                .as_deref()
                .is_some_and(|offered| cf_html_to_fragment(offered) == bytes),
            _ => false,
        }
    }

    fn fetch_files(&mut self, serial: u32, events: &std::sync::mpsc::Receiver<HostEventKind>) {
        let (tx, rx) = oneshot::channel();
        if self
            .input
            .send(EngineIn::Command(Command::FetchFiles {
                serial,
                result: tx,
            }))
            .is_err()
        {
            return;
        }
        let Some(result) = self.wait_reply(events, rx) else {
            return;
        };
        match result {
            Ok(paths) if paths_match_offer(&self.dir.join("offer-files"), &paths) => {}
            Ok(paths) => {
                let _ = std::fs::remove_file(self.dir.join("recv-error"));
                if let Err(error) = store_files(&self.dir, &paths) {
                    let _ = write_atomic(
                        &self.dir.join("recv-error"),
                        format!("files: {error}\n").as_bytes(),
                    );
                }
            }
            Err(cause) => {
                let _ = write_atomic(
                    &self.dir.join("recv-error"),
                    format!("{cause:?}\n").as_bytes(),
                );
            }
        }
    }

    fn poll(&mut self, force: bool) {
        if self.stop.load(Ordering::Acquire) {
            return;
        }
        match prepare(&self.dir) {
            Ok(Some(prepared)) => {
                let changed = prepared.fingerprint != self.fingerprint;
                if changed {
                    self.generation = self.generation.saturating_add(1);
                    self.fingerprint.clone_from(&prepared.fingerprint);
                    self.offered = false;
                }
                if force || changed {
                    let generation = self.generation;
                    self.current = Some(Current {
                        generation,
                        text: prepared.text,
                        utf16: prepared.utf16,
                        octet: prepared.octet,
                        dibv5: prepared.dibv5,
                        html: prepared.html,
                    });
                    let _ = self.input.send(EngineIn::Command(Command::LocalOffer {
                        mime_types: prepared.mime_types,
                        files: prepared.files,
                        generation,
                    }));
                    self.offered = true;
                }
                self.last_error.clear();
            }
            Ok(None) => {
                if self.offered {
                    let _ = self.input.send(EngineIn::Command(Command::RevokeLocal(
                        RevokeWhy::LocalChange,
                    )));
                }
                self.offered = false;
                self.fingerprint.clear();
                self.current = None;
                self.last_error.clear();
            }
            Err(error) => {
                if error != self.last_error {
                    let _ = write_atomic(
                        &self.dir.join("offer-error"),
                        format!("{error}\n").as_bytes(),
                    );
                    self.last_error = error;
                }
            }
        }
    }

    /// Waits for a fetch, and answers any local read that arrives meanwhile.
    /// Other events wait in `deferred` so this thread can still serve the offer.
    fn wait_reply<T>(
        &mut self,
        events: &std::sync::mpsc::Receiver<HostEventKind>,
        mut reply: oneshot::Receiver<T>,
    ) -> Option<T> {
        let started = Instant::now();
        loop {
            if self.stop.load(Ordering::Acquire) || started.elapsed() > FETCH_WAIT {
                return None;
            }
            match reply.try_recv() {
                Ok(value) => return Some(value),
                Err(oneshot::error::TryRecvError::Closed) => return None,
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
            match events.recv_timeout(Duration::from_millis(20)) {
                Ok(HostEventKind::Read {
                    mime_type,
                    generation,
                    reply,
                }) => self.answer_read(mime_type, generation, reply),
                Ok(event) => self.deferred.push_back(event),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

fn run(
    dir: PathBuf,
    input: UnboundedSender<EngineIn>,
    rx: std::sync::mpsc::Receiver<HostEventKind>,
    stop: Arc<AtomicBool>,
    force: Arc<AtomicBool>,
) {
    let mut state = Loop {
        dir,
        input,
        stop: Arc::clone(&stop),
        fingerprint: String::new(),
        generation: 0,
        current: None,
        offered: false,
        last_error: String::new(),
        deferred: VecDeque::new(),
    };
    while !stop.load(Ordering::Acquire) {
        while let Ok(event) = rx.try_recv() {
            state.on_event(event, &rx);
        }
        let kick = force.swap(false, Ordering::AcqRel);
        state.poll(kick);
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(event) => state.on_event(event, &rx),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// True when `paths` are the same tree as `offer_root` (the echo of our offer).
fn paths_match_offer(offer_root: &Path, paths: &[PathBuf]) -> bool {
    let Ok(offered) = file_map(offer_root, "") else {
        return false;
    };
    if offered.is_empty() {
        return false;
    }
    let mut got = BTreeMap::new();
    for path in paths {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        let Ok(map) = file_map(path, name) else {
            return false;
        };
        got.extend(map);
    }
    offered == got
}

fn file_map(path: &Path, rel: &str) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let mut out = BTreeMap::new();
    collect_files(path, rel, &mut out)?;
    Ok(out)
}

fn collect_files(path: &Path, rel: &str, out: &mut BTreeMap<String, Vec<u8>>) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "symlink"));
    }
    if meta.is_file() {
        if rel.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "file has no name",
            ));
        }
        out.insert(rel.to_owned(), std::fs::read(path)?);
        return Ok(());
    }
    if !meta.is_dir() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a file"));
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(path)? {
        names.push(entry?.file_name());
    }
    names.sort();
    for name in names {
        let Some(name) = name.to_str() else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "file name"));
        };
        let child = if rel.is_empty() {
            name.to_owned()
        } else {
            format!("{rel}/{name}")
        };
        collect_files(&path.join(name), &child, out)?;
    }
    Ok(())
}

fn pick_text(mimes: &[String]) -> Option<String> {
    mimes
        .iter()
        .find(|mime| mime.as_str() == TEXT_MIME)
        .or_else(|| mimes.iter().find(|mime| is_text_mime(mime)))
        .cloned()
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn load_files(dir: &Path) -> Result<LocalFiles, String> {
    if !dir.is_dir() {
        return Ok(LocalFiles::default());
    }
    let mut roots = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        roots.push(entry.path());
    }
    roots.sort();
    if roots.is_empty() {
        return Ok(LocalFiles::default());
    }
    list_files(&roots).map_err(|error| error.to_string())
}

fn fingerprint(
    text: &Option<Vec<u8>>,
    utf16: &Option<Vec<u8>>,
    octet: &Option<Vec<u8>>,
    dibv5: &Option<Vec<u8>>,
    html: &Option<Vec<u8>>,
    files: &LocalFiles,
) -> String {
    let mut raw = Vec::new();
    for field in [text, utf16, octet, dibv5, html] {
        raw.push(u8::from(field.is_some()));
        raw.extend(field.iter().flatten());
        raw.push(0xff);
    }
    for (entry, path) in files.entries.iter().zip(files.paths.iter()) {
        raw.extend(entry.path.as_bytes());
        raw.push(0);
        if let Ok(bytes) = std::fs::read(path) {
            raw.extend(bytes);
        }
    }
    sha256_hex(&raw)
}

fn copy_rec(src: &Path, dst: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if meta.is_dir() {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_rec(&entry.path(), &dst.join(entry.file_name()))?;
        }
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(src, dst)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::answer;
    use super::paths_match_offer;
    use super::prepare;
    use super::store_files;
    use gliff_proto::clipboard::TEXT_MIME;

    fn dir(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "gliff-windows-e2e-clip-{}-{}-{name}",
            std::process::id(),
            name.len()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("dir");
        path
    }

    #[test]
    fn text_is_offered_as_every_text_flavour_and_answered_from_the_file() {
        let path = dir("text");
        std::fs::write(path.join("offer-text"), b"e2e-clip-out").expect("write");
        let prepared = prepare(&path).expect("prepare").expect("an offer");
        assert!(prepared.mime_types.iter().any(|mime| mime == TEXT_MIME));
        assert!(
            !prepared
                .mime_types
                .iter()
                .any(|mime| mime == "application/octet-stream")
        );
        let body = answer(prepared.text.as_deref(), None, "UTF8_STRING").expect("body");
        assert_eq!(body, b"e2e-clip-out");
        assert!(answer(prepared.text.as_deref(), None, "image/png").is_err());
        let _ = std::fs::remove_dir_all(&path);
    }

    #[test]
    fn an_octet_offer_and_a_file_tree_are_both_visible() {
        let path = dir("files");
        std::fs::write(path.join("offer-octet"), vec![1, 2, 3, 4]).expect("octet");
        let photos = path.join("offer-files").join("photos").join("sub");
        std::fs::create_dir_all(&photos).expect("photos");
        std::fs::write(photos.join("b.txt"), b"hello").expect("b");
        std::fs::write(path.join("offer-files").join("solo.txt"), b"solo").expect("solo");
        let prepared = prepare(&path).expect("prepare").expect("an offer");
        assert!(
            prepared
                .mime_types
                .iter()
                .any(|mime| mime == "application/octet-stream")
        );
        assert!(
            prepared
                .files
                .entries
                .iter()
                .any(|entry| entry.path == "photos/sub/b.txt")
        );
        assert!(
            prepared
                .files
                .entries
                .iter()
                .any(|entry| entry.path == "solo.txt")
        );
        let again = prepare(&path).expect("prepare").expect("an offer");
        assert_eq!(prepared.fingerprint, again.fingerprint);
        std::fs::write(path.join("offer-octet"), vec![9, 9]).expect("change");
        let changed = prepare(&path).expect("prepare").expect("an offer");
        assert_ne!(prepared.fingerprint, changed.fingerprint);
        let _ = std::fs::remove_dir_all(&path);
    }

    #[test]
    fn an_empty_directory_offers_nothing_and_received_files_are_copied() {
        let path = dir("empty");
        assert!(prepare(&path).expect("prepare").is_none());
        let src = path.join("src");
        std::fs::create_dir_all(src.join("photos")).expect("src");
        std::fs::write(src.join("photos").join("a.bin"), b"abc").expect("a");
        store_files(&path, &[src.join("photos")]).expect("store");
        let got =
            std::fs::read(path.join("recv-files").join("photos").join("a.bin")).expect("read");
        assert_eq!(got, b"abc");
        let _ = std::fs::remove_dir_all(&path);
    }

    #[test]
    fn an_identical_tree_is_our_own_offer_and_a_changed_byte_is_not() {
        let path = dir("echo");
        let offer = path.join("offer-files");
        std::fs::create_dir_all(offer.join("photos").join("sub")).expect("offer");
        std::fs::write(offer.join("photos").join("a.bin"), b"abc").expect("a");
        std::fs::write(offer.join("photos").join("sub").join("b.txt"), b"hello").expect("b");
        std::fs::write(offer.join("solo.txt"), b"solo").expect("solo");
        let copy = path.join("copy");
        std::fs::create_dir_all(copy.join("photos").join("sub")).expect("copy");
        std::fs::write(copy.join("photos").join("a.bin"), b"abc").expect("a");
        std::fs::write(copy.join("photos").join("sub").join("b.txt"), b"hello").expect("b");
        std::fs::write(copy.join("solo.txt"), b"solo").expect("solo");
        let paths = vec![copy.join("photos"), copy.join("solo.txt")];
        assert!(paths_match_offer(&offer, &paths));
        std::fs::write(copy.join("solo.txt"), b"other").expect("change");
        assert!(!paths_match_offer(&offer, &paths));
        assert!(!paths_match_offer(&path.join("missing"), &paths));
        let _ = std::fs::remove_dir_all(&path);
    }

    #[test]
    fn empty_remote_offer_still_sends_saw_server_offer_when_serial_is_nonzero() {
        let path = dir("empty-remote-ack");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (bridge, host) = super::E2eClip::start(path.clone(), tx).expect("start e2e clip");

        host.event(crate::clip_engine::HostEvent::RemoteOffer {
            serial: 0,
            mime_types: Vec::new(),
            files: Vec::new(),
        });
        host.event(crate::clip_engine::HostEvent::RemoteOffer {
            serial: 7,
            mime_types: Vec::new(),
            files: Vec::new(),
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut saw = Vec::new();
        while std::time::Instant::now() < deadline {
            while let Ok(msg) = rx.try_recv() {
                if let crate::clip_link::EngineIn::Command(
                    crate::clip_engine::Command::SawServerOffer(serial),
                ) = msg
                {
                    saw.push(serial);
                }
            }
            if !saw.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        bridge.stop();
        let _ = std::fs::remove_dir_all(&path);

        assert_eq!(
            saw,
            vec![7],
            "non-zero empty RemoteOffer must acknowledge SawServerOffer(7), and serial 0 must not"
        );
    }

    #[test]
    fn utf16_dibv5_and_html_offers_convert_through_clip_formats() {
        let path = dir("converted-offers");
        let utf16: Vec<u8> = "line one\r\nline two 😀\r\n\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        std::fs::write(path.join("offer-utf16"), &utf16).expect("utf16");

        let mut png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png, 2, 1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().expect("header");
            writer
                .write_image_data(&[255, 0, 0, 128, 0, 0, 255, 255])
                .expect("pixels");
        }
        let dib = crate::clip_formats::png_to_dibv5(&png).expect("dib");
        std::fs::write(path.join("offer-dibv5"), &dib).expect("write dib");

        let cf_html = crate::clip_formats::html_to_cf_html("<p>café 日本 😀</p>".as_bytes());
        std::fs::write(path.join("offer-html"), &cf_html).expect("write html");

        let prepared = prepare(&path).expect("prepare").expect("offer");
        assert!(prepared.mime_types.iter().any(|m| m == TEXT_MIME));
        assert!(prepared.mime_types.iter().any(|m| m == "image/png"));
        assert!(prepared.mime_types.iter().any(|m| m == "text/html"));

        let text = super::answer_all(
            prepared.text.as_deref(),
            prepared.utf16.as_deref(),
            prepared.octet.as_deref(),
            prepared.dibv5.as_deref(),
            prepared.html.as_deref(),
            TEXT_MIME,
        )
        .expect("utf16 -> utf8");
        assert_eq!(text, "line one\nline two 😀\n".as_bytes());

        let out_png = super::answer_all(
            prepared.text.as_deref(),
            prepared.utf16.as_deref(),
            prepared.octet.as_deref(),
            prepared.dibv5.as_deref(),
            prepared.html.as_deref(),
            "image/png",
        )
        .expect("dibv5 -> png");
        let mut dec = png::Decoder::new(std::io::Cursor::new(&out_png))
            .read_info()
            .expect("decode");
        let mut buf = vec![0u8; dec.output_buffer_size().expect("buf size")];
        let info = dec.next_frame(&mut buf).expect("frame");
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(
            &buf[..info.buffer_size()],
            &[255, 0, 0, 128, 0, 0, 255, 255]
        );

        let out_html = super::answer_all(
            prepared.text.as_deref(),
            prepared.utf16.as_deref(),
            prepared.octet.as_deref(),
            prepared.dibv5.as_deref(),
            prepared.html.as_deref(),
            "text/html",
        )
        .expect("cf_html -> html");
        assert_eq!(
            out_html,
            "<meta http-equiv=\"content-type\" content=\"text/html; charset=utf-8\"><p>café 日本 😀</p>"
                .as_bytes()
        );

        let _ = std::fs::remove_dir_all(&path);
    }
}
