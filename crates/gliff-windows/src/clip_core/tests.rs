use gliff_proto::ClipboardFile;

use super::Bytes;
use super::Debounce;
use super::EchoGuard;
use super::LocalChange;
use super::NextOffer;
use super::RelayPath;
use super::RelayTraffic;
use super::Scan;
use super::SharedHost;
use super::Source;
use super::local_change;
use super::next_offer;
use super::relay_mimes;
use super::relay_traffic;
use super::remote_write;
use crate::clip_formats::Render;
use crate::clip_formats::WinFormat;
use crate::clip_log::Own;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn a_file() -> ClipboardFile {
    ClipboardFile {
        path: "a.txt".to_owned(),
        size: 1,
        dir: false,
    }
}

#[test]
fn a_private_or_empty_or_unmapped_clipboard_withdraws() {
    assert_eq!(
        local_change(&[WinFormat::UnicodeText], true),
        LocalChange::Withdraw
    );
    assert_eq!(local_change(&[], false), LocalChange::Withdraw);
    assert_eq!(
        local_change(
            &[WinFormat::Registered("Shell IDList Array".to_owned())],
            false
        ),
        LocalChange::Withdraw
    );
    assert_eq!(
        local_change(&[WinFormat::Hdrop], true),
        LocalChange::Withdraw
    );
}

#[test]
fn text_and_files_are_offered_together() {
    let change = local_change(&[WinFormat::Hdrop, WinFormat::UnicodeText], false);
    let LocalChange::Offer { mimes, files } = change else {
        panic!("expected an offer, got {change:?}");
    };
    assert!(files);
    assert_eq!(mimes[0], "text/plain;charset=utf-8");
    assert_eq!(
        local_change(&[WinFormat::Hdrop], false),
        LocalChange::Offer {
            mimes: vec![],
            files: true
        }
    );
}

#[test]
fn remote_offers_are_private_unless_history_is_allowed() {
    let mimes = strings(&["text/plain"]);
    let write = remote_write(&mimes, &[], false).expect("write");
    assert!(write.private);
    assert!(!write.files);
    assert_eq!(write.plans[0].render, Render::Text);
    assert!(!remote_write(&mimes, &[], true).expect("write").private);
}

#[test]
fn a_secret_stays_private_even_with_history() {
    let mimes = strings(&["text/plain", "x-kde-passwordManagerHint"]);
    assert!(remote_write(&mimes, &[], true).expect("write").private);
}

#[test]
fn a_remote_offer_with_nothing_usable_clears() {
    assert_eq!(remote_write(&[], &[], false), None);
    assert_eq!(remote_write(&strings(&["text/uri-list"]), &[], false), None);
    let with_files = remote_write(&[], &[a_file()], false).expect("files");
    assert!(with_files.files && with_files.plans.is_empty());
}

#[test]
fn remote_files_are_private_unless_history_is_allowed_and_secrets_never_are() {
    let files = [a_file()];
    let plain = remote_write(&[], &files, false).expect("write");
    assert!(plain.files && plain.private);
    let open = remote_write(&[], &files, true).expect("write");
    assert!(open.files && !open.private);
    let secret = strings(&["x-kde-passwordManagerHint"]);
    assert!(remote_write(&secret, &files, true).expect("write").private);
}

#[test]
fn our_own_writes_are_not_echoed_back() {
    let mut guard = EchoGuard::default();
    assert!(!guard.is_echo(10, false, false), "nothing written yet");
    guard.wrote(11);
    assert!(guard.is_echo(11, false, false), "the recorded sequence");
    assert!(guard.is_echo(12, true, false), "our window owns it");
    assert!(guard.is_echo(13, false, true), "our marker is on it");
    assert!(!guard.is_echo(14, false, false), "a later copy by the user");
}

#[test]
fn the_verdict_names_the_sign_of_our_own_write() {
    let mut guard = EchoGuard::default();
    assert_eq!(guard.verdict(10, false, false), Own::No);
    guard.wrote(11);
    assert_eq!(guard.verdict(11, false, false), Own::Sequence);
    assert_eq!(guard.verdict(11, true, true), Own::Owner, "owner first");
    assert_eq!(guard.verdict(12, false, true), Own::Marker);
    assert_eq!(guard.verdict(14, false, false), Own::No);
}

#[test]
fn a_copy_in_one_place_is_one_offer_on_each_side() {
    let mut guard = EchoGuard::default();
    assert!(!guard.is_echo(1, false, false));
    guard.wrote(2);
    assert!(guard.is_echo(2, true, true));
    assert!(!guard.is_echo(3, false, false));
}

#[test]
fn a_burst_of_updates_settles_once() {
    let mut debounce = Debounce::default();
    assert!(debounce.update(), "the first update arms the timer");
    assert!(!debounce.update());
    assert!(!debounce.update());
    assert!(debounce.settle());
    assert!(!debounce.settle(), "nothing pending any more");
    assert!(debounce.update(), "the next burst arms it again");
}

#[test]
fn a_windows_snip_is_offered_as_one_png() {
    for formats in [
        vec![WinFormat::Dib, WinFormat::DibV5],
        vec![WinFormat::Png, WinFormat::Dib, WinFormat::DibV5],
    ] {
        assert_eq!(
            local_change(&formats, false),
            LocalChange::Offer {
                mimes: strings(&["image/png"]),
                files: false
            },
            "{formats:?}"
        );
    }
}

#[test]
fn a_private_picture_is_not_offered() {
    assert_eq!(
        local_change(&[WinFormat::Png, WinFormat::DibV5], true),
        LocalChange::Withdraw
    );
}

fn remote_rescan(bytes: Bytes, shown: Option<u32>) -> NextOffer {
    next_offer(
        Scan::Rescan,
        Source::Remote { session: 1 },
        bytes,
        shown,
        false,
    )
}

#[test]
fn a_held_copy_from_one_tab_is_offered_when_another_tab_is_shown() {
    assert_eq!(remote_rescan(Bytes::Held, Some(2)), NextOffer::Relay);
}

#[test]
fn a_promised_copy_is_fetched_before_it_is_offered_to_another_tab() {
    assert_eq!(
        remote_rescan(Bytes::Promised, Some(2)),
        NextOffer::Materialize
    );
}

#[test]
fn a_copy_the_owner_could_not_supply_is_not_offered() {
    assert_eq!(remote_rescan(Bytes::Missing, Some(2)), NextOffer::Skip);
}

#[test]
fn a_session_is_never_offered_its_own_remote_copy() {
    assert_eq!(remote_rescan(Bytes::Held, Some(1)), NextOffer::Skip);
    assert_eq!(remote_rescan(Bytes::Promised, Some(1)), NextOffer::Skip);
    assert_eq!(
        next_offer(
            Scan::Rescan,
            Source::Remote { session: 1 },
            Bytes::Held,
            Some(1),
            true,
        ),
        NextOffer::Restore,
        "after a relay the originating tab is offered the held copy again"
    );
    assert_eq!(
        next_offer(
            Scan::Change,
            Source::Remote { session: 1 },
            Bytes::Promised,
            Some(1),
            false,
        ),
        NextOffer::Skip
    );
}

#[test]
fn a_local_copy_is_offered_on_a_change_and_on_a_rescan() {
    assert_eq!(
        next_offer(Scan::Change, Source::Local, Bytes::Held, Some(2), false),
        NextOffer::Local
    );
    assert_eq!(
        next_offer(Scan::Rescan, Source::Local, Bytes::Held, Some(2), false),
        NextOffer::Local
    );
}

#[test]
fn a_rescan_with_nothing_shown_offers_nothing_from_a_remote_copy() {
    assert_eq!(remote_rescan(Bytes::Held, None), NextOffer::Skip);
    assert_eq!(remote_rescan(Bytes::Promised, None), NextOffer::Skip);
}

#[test]
fn offering_a_promised_copy_storms_when_the_owner_cannot_serve() {
    assert_eq!(
        relay_traffic(RelayPath::AdvertisePromises, Bytes::Promised, false, 3),
        RelayTraffic {
            offers: 1,
            owner_fetches: 3,
            refusals: 3,
            served: 0,
        },
        "each host request fetches the owner and is refused"
    );
}

#[test]
fn a_failed_fetch_before_the_offer_does_not_storm() {
    assert_eq!(
        relay_traffic(RelayPath::FetchThenOffer, Bytes::Promised, false, 3),
        RelayTraffic {
            offers: 0,
            owner_fetches: 1,
            refusals: 0,
            served: 0,
        }
    );
}

#[test]
fn a_successful_fetch_before_the_offer_serves_the_other_tab() {
    assert_eq!(
        relay_traffic(RelayPath::FetchThenOffer, Bytes::Promised, true, 3),
        RelayTraffic {
            offers: 1,
            owner_fetches: 1,
            refusals: 0,
            served: 3,
        },
        "the other tab is served from the held bytes, with no further owner fetch"
    );
}

#[test]
fn a_shared_host_copy_still_pastes_after_returning_to_the_first_tab() {
    let mut host = SharedHost::two_tabs(0);
    host.host_copied();
    host.show(1);
    assert!(
        host.host_can_paste(),
        "the second tab is offered the held copy"
    );
    assert_eq!(host.owner_fetches(), 1);
    host.show(0);
    assert!(
        host.host_can_paste(),
        "returning to the first tab must leave a live source on the shared host"
    );
    assert_eq!(
        host.owner_fetches(),
        1,
        "the owner is fetched once per copy"
    );
}

#[test]
fn a_newer_shared_host_copy_replaces_the_relayed_one() {
    let mut host = SharedHost::two_tabs(0);
    host.host_copied();
    host.show(1);
    host.host_copied();
    assert!(host.host_can_paste());
    assert_eq!(
        host.owner_fetches(),
        1,
        "a newer host copy does not fetch the old owner again by itself"
    );
}

#[test]
fn a_shared_host_copy_still_pastes_when_the_second_session_drops() {
    let mut host = SharedHost::two_tabs(0);
    host.host_copied();
    host.show(1);
    host.drop_session(1);
    assert!(
        host.host_can_paste(),
        "dropping the second session must restore a live source on the shared host"
    );
    assert_eq!(host.owner_fetches(), 1);
}

#[test]
fn a_held_copy_is_served_without_fetching_the_owner_again() {
    assert_eq!(
        relay_traffic(RelayPath::FetchThenOffer, Bytes::Held, false, 3),
        RelayTraffic {
            offers: 1,
            owner_fetches: 0,
            refusals: 0,
            served: 3,
        },
        "same-host: the owner can no longer serve, and the held bytes still can"
    );
}

#[test]
fn text_from_another_tab_is_relayed_and_files_and_secrets_are_not() {
    let text = relay_mimes(&strings(&["text/plain"]), false);
    assert!(
        text.iter().any(|mime| mime.starts_with("text/plain")),
        "text is offered: {text:?}"
    );
    assert_eq!(
        relay_mimes(&strings(&["text/plain", "text/uri-list"]), false),
        text,
        "a tab switch must not list the other host's files"
    );
    assert!(
        relay_mimes(&strings(&["text/uri-list"]), false).is_empty(),
        "a files-only copy has nothing to offer without listing files"
    );
    assert!(relay_mimes(&strings(&["text/plain", "x-kde-passwordManagerHint"]), true).is_empty());
}

#[test]
fn a_remote_picture_is_advertised_as_png_and_bitmap_and_kept_out_of_history() {
    let mimes = strings(&["image/png"]);
    let write = remote_write(&mimes, &[], false).expect("write");
    assert!(write.private, "history is off unless asked for");
    assert_eq!(
        write
            .plans
            .iter()
            .map(|p| (p.format.clone(), p.render))
            .collect::<Vec<_>>(),
        [
            (WinFormat::Png, Render::Passthrough),
            (WinFormat::DibV5, Render::PngToDib)
        ]
    );
    assert!(!remote_write(&mimes, &[], true).expect("write").private);
}
