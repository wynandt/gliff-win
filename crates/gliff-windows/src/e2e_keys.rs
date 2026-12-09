//! Keys for `--e2e-dir`: `type.txt` in that directory is sent to the session
//! as evdev keys, without the keyboard hook and without a call to
//! `SendInput`. The positions are the US set-1 scan codes. The compositor
//! then applies the keymap this client already sent, so the characters match
//! a US layout and differ on another one.
//!
//! `scripts/e2e.ps1` writes `type.txt` only when `-IncludeTyping` is set.

use std::fmt;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::Duration;

use crate::e2e_report::write_atomic;
use crate::keymap::KeyEvent;
use crate::keymap::Prefix;
use crate::keymap::Press;
use crate::keymap::evdev;
use crate::route::InputRoute;
use crate::session::UiCmd;

/// The longest `type.txt` this will send.
const MAX_CHARS: usize = 64;

/// Why `type.txt` was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeError {
    /// Nothing in the file.
    Empty,
    /// More than [`MAX_CHARS`] characters.
    TooLong,
    /// A character with no US set-1 key.
    Unmapped(char),
}

impl fmt::Display for TypeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("empty"),
            Self::TooLong => write!(f, "longer than {MAX_CHARS} characters"),
            Self::Unmapped(ch) => write!(f, "no key for {ch:?}"),
        }
    }
}

/// Down then Up for each character of `text`.
pub fn events_for(text: &str) -> Result<Vec<KeyEvent>, TypeError> {
    let count = text.chars().count();
    if count == 0 {
        return Err(TypeError::Empty);
    }
    if count > MAX_CHARS {
        return Err(TypeError::TooLong);
    }
    let mut events = Vec::with_capacity(count * 2);
    for ch in text.chars() {
        let scan = us_scan(ch).ok_or(TypeError::Unmapped(ch))?;
        let key = evdev(0, scan, Prefix::None).ok_or(TypeError::Unmapped(ch))?;
        events.push(KeyEvent {
            key,
            press: Press::Down,
        });
        events.push(KeyEvent {
            key,
            press: Press::Up,
        });
    }
    Ok(events)
}

/// The set-1 scan code of a US key, without an E0 prefix.
fn us_scan(ch: char) -> Option<u16> {
    Some(match ch {
        'a' => 0x1e,
        'b' => 0x30,
        'c' => 0x2e,
        'd' => 0x20,
        'e' => 0x12,
        'f' => 0x21,
        'g' => 0x22,
        'h' => 0x23,
        'i' => 0x17,
        'j' => 0x24,
        'k' => 0x25,
        'l' => 0x26,
        'm' => 0x32,
        'n' => 0x31,
        'o' => 0x18,
        'p' => 0x19,
        'q' => 0x10,
        'r' => 0x13,
        's' => 0x1f,
        't' => 0x14,
        'u' => 0x16,
        'v' => 0x2f,
        'w' => 0x11,
        'x' => 0x2d,
        'y' => 0x15,
        'z' => 0x2c,
        '1' => 0x02,
        '2' => 0x03,
        '3' => 0x04,
        '4' => 0x05,
        '5' => 0x06,
        '6' => 0x07,
        '7' => 0x08,
        '8' => 0x09,
        '9' => 0x0a,
        '0' => 0x0b,
        ' ' => 0x39,
        _ => return None,
    })
}

/// The thread that watches `type.txt`.
pub struct KeyWatch {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl KeyWatch {
    /// Starts the watcher. It sends when `type.txt` is non-empty and has
    /// stayed the same across two reads.
    pub fn spawn(dir: PathBuf, route: Arc<InputRoute<UiCmd>>) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("gliff-e2e-keys".to_owned())
            .spawn(move || watch(dir, route, flag))?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }

    /// Asks the watcher to leave and waits for it.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for KeyWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn watch(dir: PathBuf, route: Arc<InputRoute<UiCmd>>, stop: Arc<AtomicBool>) {
    let mut pending = String::new();
    let mut sent = String::new();
    while !stop.load(Ordering::Acquire) {
        let stable = match std::fs::read_to_string(dir.join("type.txt")) {
            Ok(text) => {
                let text = text.trim_end_matches(['\r', '\n']).to_owned();
                let same = text == pending;
                if !same {
                    pending = text;
                }
                same
            }
            Err(_) => {
                pending.clear();
                false
            }
        };
        if stable && !pending.is_empty() && pending != sent {
            match events_for(&pending) {
                Ok(events) => {
                    let count = events.len() / 2;
                    if route.send(UiCmd::Keys(events)) {
                        let _ = write_atomic(
                            &dir.join("type.done"),
                            format!("sent {count}\n").as_bytes(),
                        );
                        sent = pending.clone();
                    }
                }
                Err(error) => {
                    let _ = write_atomic(&dir.join("type.error"), format!("{error}\n").as_bytes());
                    sent = pending.clone();
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The file the watcher reads.
pub fn type_path(dir: &Path) -> PathBuf {
    dir.join("type.txt")
}

#[cfg(test)]
mod tests {
    use super::TypeError;
    use super::events_for;
    use crate::keymap::Evdev;
    use crate::keymap::Press;

    #[test]
    fn q_is_evdev_16_down_then_up() {
        let events = events_for("q").expect("q");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].key, Evdev(16));
        assert_eq!(events[0].press, Press::Down);
        assert_eq!(events[1].key, Evdev(16));
        assert_eq!(events[1].press, Press::Up);
    }

    #[test]
    fn a_word_is_one_down_up_pair_per_letter() {
        let events = events_for("gliff").expect("word");
        assert_eq!(events.len(), 10);
        assert!(events.iter().all(|event| event.key.0 > 0));
    }

    #[test]
    fn empty_long_and_unmapped_text_are_refused() {
        assert_eq!(events_for("").expect_err("empty"), TypeError::Empty);
        let long = "a".repeat(65);
        assert_eq!(events_for(&long).expect_err("long"), TypeError::TooLong);
        assert_eq!(
            events_for("Q").expect_err("shifted"),
            TypeError::Unmapped('Q')
        );
    }
}
