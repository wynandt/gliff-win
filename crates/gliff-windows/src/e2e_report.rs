//! The `--frame-report` file: one decoded picture's size and the SHA-256 of
//! its planes, rewritten as pictures arrive. `scripts/e2e.ps1` reads it.
//!
//! A GPU picture that never left the device has no planes here. `sha256` is
//! then empty and `frames` still counts.

use std::fmt::Write;
use std::io;
use std::path::Path;

use sha2::Digest;
use sha2::Sha256;

use crate::session::Picture;
use crate::yuv::Sampling;
use crate::yuv::YuvFrame;

/// What one run has decoded so far.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FrameReport {
    pub frames: u64,
    pub stream: (u32, u32),
    pub view: (u32, u32),
    /// `"420"` or `"444"`.
    pub sampling: String,
    /// Lower-case hex of the Y, U and V planes in that order, or empty when
    /// the picture stayed on the GPU.
    pub sha256: String,
}

/// The fields of one decoded picture that the report keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    pub stream: (u32, u32),
    pub view: (u32, u32),
    pub sampling: &'static str,
    pub sha256: Option<String>,
}

impl FrameReport {
    /// The report after one more decoded picture. A picture with no CPU
    /// planes keeps the hash already recorded.
    pub fn push(&self, sample: &Sample) -> Self {
        Self {
            frames: self.frames.saturating_add(1),
            stream: sample.stream,
            view: sample.view,
            sampling: sample.sampling.to_owned(),
            sha256: sample.sha256.clone().unwrap_or_else(|| self.sha256.clone()),
        }
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// Writes `path` through a temporary sibling with a single rename attempt
    /// so UI-thread frame updates never block on retry sleeps. A reader never
    /// sees half a file, and a later write replaces the earlier one.
    pub fn write(&self, path: &Path) -> io::Result<()> {
        let text = self
            .to_json()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        crate::atomic_write::write_atomic_no_retry(path, text.as_bytes())
    }
}

/// True once `frames` has reached a positive `--exit-after-frames`.
pub fn exit_reached(frames: u64, after: Option<u64>) -> bool {
    after.is_some_and(|n| n > 0 && frames >= n)
}

/// The report's view of one decoded picture, including the plane SHA-256.
pub fn sample(picture: &Picture) -> Sample {
    Sample {
        stream: picture.geometry.stream,
        view: picture.geometry.view,
        sampling: sampling_name(picture.frame.sampling()),
        sha256: hash_planes(&picture.frame),
    }
}

/// The report's view of one decoded picture without hashing its planes, used
/// when only `--exit-after-frames` is active.
pub fn sample_metadata(picture: &Picture) -> Sample {
    Sample {
        stream: picture.geometry.stream,
        view: picture.geometry.view,
        sampling: sampling_name(picture.frame.sampling()),
        sha256: None,
    }
}

/// Decides how a newly presented picture is observed for `--frame-report` and
/// `--exit-after-frames`. Normal playback (`false, false`) returns `None` so
/// per-frame SHA-256 hashing is skipped completely.
pub fn observe_picture(
    frame_report: bool,
    exit_after_frames: bool,
    picture: &Picture,
) -> Option<Sample> {
    if frame_report {
        Some(sample(picture))
    } else if exit_after_frames {
        Some(sample_metadata(picture))
    } else {
        None
    }
}

/// `"420"` or `"444"`.
pub fn sampling_name(sampling: Sampling) -> &'static str {
    match sampling {
        Sampling::Half => "420",
        Sampling::Full => "444",
    }
}

/// SHA-256 of the tight planes, when they are all present.
pub fn hash_planes(frame: &YuvFrame) -> Option<String> {
    let (width, height) = frame.size();
    let luma = width as usize * height as usize;
    let (cw, ch) = frame.sampling().chroma_size((width, height));
    let chroma = cw as usize * ch as usize;
    if frame.y().len() != luma || frame.u().len() != chroma || frame.v().len() != chroma {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(frame.y());
    hasher.update(frame.u());
    hasher.update(frame.v());
    Some(hex(&hasher.finalize()))
}

/// SHA-256 of `bytes`, lower-case hex. The clipboard bridge fingerprints an
/// offer with this, and the tests check the known answer for `abc`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").expect("a string accepts formatted text");
    }
    out
}

/// Writes `bytes` to `path` by renaming a sibling into place.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    crate::atomic_write::write_atomic(path, bytes)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::FrameReport;
    use super::exit_reached;
    use super::hash_planes;
    use super::observe_picture;
    use super::sample;
    use super::sample_metadata;
    use super::sampling_name;
    use super::sha256_hex;
    use crate::session::Geometry;
    use crate::session::Picture;
    use crate::yuv::Sampling;
    use crate::yuv::YuvFrame;

    #[test]
    fn sha256_of_abc_matches_the_test_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_cpu_picture_is_hashed_and_a_gpu_picture_is_not() {
        let frame = YuvFrame::solid((2, 2), [1, 2, 3]).expect("solid");
        let hash = hash_planes(&frame).expect("planes");
        assert_eq!(hash.len(), 64);
        assert_eq!(sampling_name(frame.sampling()), "420");
        let wide = YuvFrame::sampled(
            Sampling::Full,
            (2, 2),
            crate::yuv::PooledBuf::detached(vec![9; 4]),
            crate::yuv::PooledBuf::detached(vec![8; 4]),
            crate::yuv::PooledBuf::detached(vec![7; 4]),
            Instant::now(),
        )
        .expect("full");
        assert_eq!(sampling_name(wide.sampling()), "444");
        assert!(hash_planes(&wide).is_some());
    }

    #[test]
    fn push_counts_and_keeps_a_hash_when_the_next_picture_has_none() {
        let frame = YuvFrame::solid((2, 2), [4, 5, 6]).expect("solid");
        let picture = Picture {
            frame,
            geometry: Geometry {
                stream: (8, 6),
                view: (8, 6),
                scale_milli: 1000,
            },
            frame_id: 1,
        };
        let first = sample(&picture);
        let report = FrameReport::default().push(&first);
        assert_eq!(report.frames, 1);
        assert_eq!(report.stream, (8, 6));
        assert_eq!(report.sampling, "420");
        assert_eq!(report.sha256.len(), 64);
        let again = report.push(&super::Sample {
            stream: (4, 4),
            view: (4, 4),
            sampling: "420",
            sha256: None,
        });
        assert_eq!(again.frames, 2);
        assert_eq!(again.sha256, report.sha256);
        assert_eq!(again.stream, (4, 4));
        let text = again.to_json().expect("json");
        assert_eq!(FrameReport::from_json(&text).expect("parse"), again);
    }

    #[test]
    fn sample_metadata_counts_without_hashing() {
        let frame = YuvFrame::solid((4, 2), [4, 5, 6]).expect("solid");
        let picture = Picture {
            frame,
            geometry: Geometry {
                stream: (4, 2),
                view: (4, 2),
                scale_milli: 1000,
            },
            frame_id: 7,
        };
        let meta = sample_metadata(&picture);
        assert_eq!(meta.sha256, None);
        let report = FrameReport::default().push(&meta);
        assert_eq!(report.frames, 1);
        assert_eq!(report.stream, (4, 2));
        assert_eq!(report.sampling, "420");
        assert!(report.sha256.is_empty());
    }

    #[test]
    fn observe_picture_skips_normal_playback_and_hashes_only_for_frame_report() {
        let frame_420 = YuvFrame::solid((4, 2), [11, 22, 33]).expect("solid 420");
        let mut planes_420 = Vec::new();
        planes_420.extend_from_slice(frame_420.y());
        planes_420.extend_from_slice(frame_420.u());
        planes_420.extend_from_slice(frame_420.v());
        let expected_420 = sha256_hex(&planes_420);
        let pic_420 = Picture {
            frame: frame_420,
            geometry: Geometry {
                stream: (4, 2),
                view: (8, 4),
                scale_milli: 2000,
            },
            frame_id: 10,
        };

        assert_eq!(observe_picture(false, false, &pic_420), None);
        assert_eq!(
            observe_picture(false, true, &pic_420),
            Some(super::Sample {
                stream: (4, 2),
                view: (8, 4),
                sampling: "420",
                sha256: None,
            })
        );
        for exit_after_frames in [false, true] {
            assert_eq!(
                observe_picture(true, exit_after_frames, &pic_420),
                Some(super::Sample {
                    stream: (4, 2),
                    view: (8, 4),
                    sampling: "420",
                    sha256: Some(expected_420.clone()),
                })
            );
        }

        let frame_444 = YuvFrame::sampled(
            Sampling::Full,
            (2, 2),
            crate::yuv::PooledBuf::detached(vec![1, 2, 3, 4]),
            crate::yuv::PooledBuf::detached(vec![5, 6, 7, 8]),
            crate::yuv::PooledBuf::detached(vec![9, 10, 11, 12]),
            Instant::now(),
        )
        .expect("444");
        let expected_444 = sha256_hex(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        let pic_444 = Picture {
            frame: frame_444,
            geometry: Geometry {
                stream: (2, 2),
                view: (2, 2),
                scale_milli: 1000,
            },
            frame_id: 11,
        };
        assert_eq!(observe_picture(false, false, &pic_444), None);
        assert_eq!(
            observe_picture(false, true, &pic_444),
            Some(super::Sample {
                stream: (2, 2),
                view: (2, 2),
                sampling: "444",
                sha256: None,
            })
        );
        assert_eq!(
            observe_picture(true, false, &pic_444),
            Some(super::Sample {
                stream: (2, 2),
                view: (2, 2),
                sampling: "444",
                sha256: Some(expected_444),
            })
        );
    }

    #[test]
    fn exit_reached_needs_a_positive_count() {
        assert!(!exit_reached(3, None));
        assert!(!exit_reached(3, Some(0)));
        assert!(!exit_reached(3, Some(4)));
        assert!(exit_reached(4, Some(4)));
    }

    #[test]
    fn write_replaces_the_previous_file() {
        let dir = std::env::temp_dir().join(format!(
            "gliff-windows-e2e-report-{}-{}",
            std::process::id(),
            sha256_hex(b"dir")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("frames.json");
        let first = FrameReport {
            frames: 1,
            ..FrameReport::default()
        };
        first.write(&path).expect("first");
        let second = FrameReport {
            frames: 2,
            sha256: "ab".to_owned(),
            ..FrameReport::default()
        };
        second.write(&path).expect("second");
        let got =
            FrameReport::from_json(&std::fs::read_to_string(&path).expect("read")).expect("parse");
        assert_eq!(got, second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_write_atomic_cleans_up_its_temporary_file() {
        let dir = std::env::temp_dir().join(format!(
            "gliff-windows-e2e-report-fail-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let blocked = dir.join("blocked");
        std::fs::create_dir_all(&blocked).expect("blocked dir");
        assert!(
            super::write_atomic(&blocked, b"payload").is_err(),
            "renaming a file over a directory must fail"
        );
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .expect("read dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            entries,
            vec![std::ffi::OsString::from("blocked")],
            "failed write_atomic must not leave a .tmp sibling behind"
        );
    }
}
