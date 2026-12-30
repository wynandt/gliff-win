//! The clipboard rules that need no Windows and no network: what a local
//! change turns into, what a remote offer turns into, how the client tells
//! its own clipboard writes from another program's, which flavours of a
//! remote copy may be offered to another tab, and whether those bytes are
//! still a promise or already held.
//!
//! The Win32 thread (`clip_win`) gathers the facts and acts on the answers;
//! the transfer bookkeeping (serials, revocation) is in `clip_engine`.

use gliff_proto::ClipboardFile;
use gliff_proto::clipboard;

use crate::clip_formats;
use crate::clip_formats::RemotePlan;
use crate::clip_formats::WinFormat;
use crate::clip_log::Own;

/// What a change of the Windows clipboard becomes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalChange {
    /// Nothing to forward: an empty clipboard, formats with no mapping, or a
    /// copy that asked to stay private. The previous offer is withdrawn.
    Withdraw,
    /// Offer these flavours, and the files behind `CF_HDROP` when `files`.
    Offer { mimes: Vec<String>, files: bool },
}

/// The offer for a clipboard holding `formats`. `private` is
/// [`clip_formats::is_private`] for them.
pub fn local_change(formats: &[WinFormat], private: bool) -> LocalChange {
    if private {
        return LocalChange::Withdraw;
    }
    let mimes = clip_formats::offer_mimes(formats);
    let files = formats.contains(&WinFormat::Hdrop);
    if mimes.is_empty() && !files {
        LocalChange::Withdraw
    } else {
        LocalChange::Offer { mimes, files }
    }
}

/// What to put on the Windows clipboard for an offer from the remote side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteWrite {
    /// Formats to promise, each rendered on demand.
    pub plans: Vec<RemotePlan>,
    /// Promise `CF_HDROP` and `Preferred DropEffect` for the files.
    pub files: bool,
    /// Keep the copy out of history, sync and monitors: the privacy formats.
    pub private: bool,
}

/// The write for a remote offer, or `None` for an offer with nothing
/// Windows can use (the clipboard is cleared, if it is still ours).
/// `allow_history` is `--clipboard-history`. A secret (the remote offer
/// carries the password manager hint) is private either way.
pub fn remote_write(
    mimes: &[String],
    files: &[ClipboardFile],
    allow_history: bool,
) -> Option<RemoteWrite> {
    let plans = clip_formats::plan_remote(mimes);
    let files = !files.is_empty();
    if plans.is_empty() && !files {
        return None;
    }
    Some(RemoteWrite {
        plans,
        files,
        private: !allow_history || clip_formats::remote_is_sensitive(mimes),
    })
}

/// Who supplied the contents now on the clipboard.
///
/// A local copy belongs to Windows. A remote copy belongs to the session
/// whose host offered it. The echo guard still recognises this client's own
/// writes; this type records which session those writes came from, so a
/// rescan can offer the copy to a different session without echoing it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// A program on Windows copied, or the clipboard is not this client's.
    Local,
    /// Session `session` offered this copy, and this client wrote it.
    Remote { session: u32 },
}

/// Why the clipboard is being read for an offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scan {
    /// The clipboard contents changed.
    Change,
    /// The shown tab changed, or sharing was turned back on.
    Rescan,
}

/// Whether the bytes of a remote copy can be served without the owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bytes {
    /// Delayed-render promises: a paste still fetches the owning session.
    Promised,
    /// Fetched from the owner and written as real clipboard data.
    Held,
    /// The owner could not supply the bytes. Nothing is offered.
    Missing,
}

/// What a scan of the clipboard should send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextOffer {
    /// Send nothing: this client's write echoing, the owning session, a
    /// secret, a copy with no flavour that may cross tabs, or a remote copy
    /// whose bytes the owner could not supply.
    Skip,
    /// Offer the Windows clipboard as a local copy.
    Local,
    /// Fetch the owning session once, write the bytes, then offer them.
    Materialize,
    /// Offer another session's remote copy to the session shown now. The
    /// bytes are already held.
    Relay,
}

/// The offer a scan produces for `shown`.
///
/// A change of a [`Source::Remote`] clipboard is this client's own write and
/// is not offered. A rescan offers a [`Source::Local`] clipboard to the
/// shown session. A remote copy offered to a different shown session is
/// fetched first when its bytes are still a promise, offered when they are
/// held, and left unoffered when the owner could not supply them. The
/// session that supplied the copy never receives it back.
pub fn next_offer(scan: Scan, source: Source, bytes: Bytes, shown: Option<u32>) -> NextOffer {
    match (scan, source, shown) {
        (_, Source::Local, _) => NextOffer::Local,
        (Scan::Change, Source::Remote { .. }, _) => NextOffer::Skip,
        (Scan::Rescan, Source::Remote { .. }, None) => NextOffer::Skip,
        (Scan::Rescan, Source::Remote { session }, Some(shown)) if session == shown => {
            NextOffer::Skip
        }
        (Scan::Rescan, Source::Remote { .. }, Some(_)) => match bytes {
            Bytes::Promised => NextOffer::Materialize,
            Bytes::Held => NextOffer::Relay,
            Bytes::Missing => NextOffer::Skip,
        },
    }
}

/// Counts from showing another tab that holds a remote copy, then the newly
/// shown host asking `asks` times for the body.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RelayTraffic {
    /// Offers sent to the newly shown session.
    pub offers: u32,
    /// Fetches of the owning session.
    pub owner_fetches: u32,
    /// Requests refused because the body was not there.
    pub refusals: u32,
    /// Requests answered with the body.
    pub served: u32,
}

/// How a tab switch offers a remote copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayPath {
    /// Offer while the bytes are still a promise. Each host request then
    /// fetches the owner.
    AdvertisePromises,
    /// Fetch once, then offer held bytes, or offer nothing.
    FetchThenOffer,
}

/// Traffic from a tab switch that holds a remote copy.
///
/// [`RelayPath::AdvertisePromises`] offers while the bytes are still a
/// promise: each host request then fetches the owner. When that fetch
/// fails, every request is refused and the host asks again.
/// [`RelayPath::FetchThenOffer`] follows [`next_offer`]: fetch once, then
/// offer held bytes, or offer nothing.
pub fn relay_traffic(path: RelayPath, bytes: Bytes, owner_ok: bool, asks: u32) -> RelayTraffic {
    if path == RelayPath::AdvertisePromises {
        return advertise_promised(bytes, owner_ok, asks);
    }
    match next_offer(Scan::Rescan, Source::Remote { session: 1 }, bytes, Some(2)) {
        NextOffer::Skip | NextOffer::Local => RelayTraffic::default(),
        NextOffer::Materialize => {
            let mut traffic = RelayTraffic {
                owner_fetches: 1,
                ..RelayTraffic::default()
            };
            if !owner_ok {
                return traffic;
            }
            traffic.offers = 1;
            traffic.served = asks;
            traffic
        }
        NextOffer::Relay => serve_held(asks),
    }
}

fn advertise_promised(bytes: Bytes, owner_ok: bool, asks: u32) -> RelayTraffic {
    let mut traffic = RelayTraffic {
        offers: 1,
        ..RelayTraffic::default()
    };
    if bytes == Bytes::Held {
        traffic.served = asks;
        return traffic;
    }
    for _ in 0..asks {
        traffic.owner_fetches += 1;
        if owner_ok && bytes == Bytes::Promised {
            traffic.served += 1;
        } else {
            traffic.refusals += 1;
        }
    }
    traffic
}

fn serve_held(asks: u32) -> RelayTraffic {
    RelayTraffic {
        offers: 1,
        served: asks,
        ..RelayTraffic::default()
    }
}

/// The flavours of a remote copy that may be offered to another tab.
///
/// Files are left out: listing them would fetch and spool the other host's
/// files on a tab switch. A secret is left out entirely. An empty result
/// means nothing is offered.
pub fn relay_mimes(mime_types: &[String], sensitive: bool) -> Vec<String> {
    if sensitive {
        return Vec::new();
    }
    let kept: Vec<String> = mime_types
        .iter()
        .filter(|mime| *mime != clip_formats::PASSWORD_HINT_MIME && !clipboard::is_file_mime(mime))
        .cloned()
        .collect();
    clipboard::forwardable_mimes(&kept)
}

/// Tells the client's own clipboard writes from other programs'.
///
/// An update is ours when its sequence number is the one recorded after our
/// last write, when our window owns the clipboard, or when it carries our
/// marker format. Anything else is the user's, or another program's.
#[derive(Debug, Default)]
pub struct EchoGuard {
    own_sequence: Option<u32>,
}

impl EchoGuard {
    /// Record the sequence number the clipboard has after one of our writes.
    pub fn wrote(&mut self, sequence: u32) {
        self.own_sequence = Some(sequence);
    }

    /// Whether, and by which sign, a change is our own write. Owner and
    /// marker are checked first: they hold even when the sequence does not.
    pub fn verdict(&self, sequence: u32, owner_is_us: bool, has_marker: bool) -> Own {
        if owner_is_us {
            Own::Owner
        } else if has_marker {
            Own::Marker
        } else if self.own_sequence == Some(sequence) {
            Own::Sequence
        } else {
            Own::No
        }
    }

    pub fn is_echo(&self, sequence: u32, owner_is_us: bool, has_marker: bool) -> bool {
        self.verdict(sequence, owner_is_us, has_marker) != Own::No
    }
}

/// Collapses a burst of clipboard updates into one reaction. Programs write
/// a clipboard in several steps; the client reads it after a quiet period.
#[derive(Debug, Default)]
pub struct Debounce {
    pending: bool,
}

impl Debounce {
    /// An update arrived. Returns true when this one starts the quiet period
    /// (the caller arms its timer); later ones inside it only extend it.
    pub fn update(&mut self) -> bool {
        !std::mem::replace(&mut self.pending, true)
    }

    /// The timer fired: the burst is over. Returns whether to react.
    pub fn settle(&mut self) -> bool {
        std::mem::replace(&mut self.pending, false)
    }
}

#[cfg(test)]
mod tests;
