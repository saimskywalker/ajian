//! Repairs of recordings made by real encoders, proved by decoding every
//! frame. Needs `ffmpeg` with libx264 and libx265, so it runs only on
//! request: `cargo test -p ajian-repair --test ffmpeg -- --ignored`.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::ops::ControlFlow;
use std::path::Path;
use std::process::Command;

use ajian_repair::{Limits, repair_file};

fn ffmpeg(arguments: &[&str]) -> Vec<u8> {
    let run = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(arguments)
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success() && errors.is_empty(), "{errors}");
    run.stdout
}

/// Records `seconds` of a moving test picture and sound.
fn record(path: &Path, seconds: &str, codecs: &str) {
    let sound = "aevalsrc=0.3*sin(2*PI*(300+200*sin(t))*t)+0.1*random(1)\
                 |0.2*random(2)*lt(mod(t\\,0.5)\\,0.05):s=48000";
    let mut arguments = vec!["-f", "lavfi", "-i", "testsrc2=size=320x240:rate=30"];
    arguments.extend(["-f", "lavfi", "-i", sound, "-t", seconds]);
    arguments.extend(codecs.split_whitespace());
    arguments.push(path.to_str().unwrap());
    ffmpeg(&arguments);
}

/// Time, length, size and checksum of every decoded frame.
fn decoded(path: &Path) -> String {
    let path = path.to_str().unwrap();
    String::from_utf8(ffmpeg(&["-i", path, "-f", "framemd5", "-"])).unwrap()
}

#[test]
#[ignore = "needs ffmpeg"]
fn every_frame_decodes_as_in_the_whole_recording() {
    let folder = std::env::temp_dir().join(format!("ajian-ffmpeg-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let x264 = "-c:v libx264 -preset veryfast -pix_fmt yuv420p";
    let x265 = "-c:v libx265 -preset ultrafast -pix_fmt yuv420p -tag:v hvc1";
    let cases = [
        ("mp4", format!("{x264} -c:a aac")),
        (
            "mp4",
            format!("{x264} -bf 3 -slices 4 -c:a aac -ac 1 -ar 44100"),
        ),
        (
            "mp4",
            format!("{x264} -flags +ilme+ildct -x264-params tff=1 -c:a aac"),
        ),
        ("mov", format!("{x264} -profile:v baseline -c:a pcm_s16le")),
        (
            "mp4",
            format!("{x265} -x265-params log-level=error:bframes=4:open-gop=1:keyint=30 -c:a aac"),
        ),
    ];
    for (extension, codecs) in cases {
        let place = |name: &str| folder.join(format!("{name}.{extension}"));
        let (good, whole, broken, fixed) = (
            place("good"),
            place("whole"),
            place("broken"),
            place("fixed"),
        );
        record(&good, "3", &codecs);
        record(&whole, "8", &codecs);
        // Power lost before the index was written.
        let mut data = std::fs::read(&whole).unwrap();
        let index = data.windows(4).rposition(|w| w == b"moov").unwrap();
        data.truncate(index - 4);
        std::fs::write(&broken, data).unwrap();
        let _ = std::fs::remove_file(&fixed);
        let report = repair_file(
            &broken,
            Some(&good),
            &fixed,
            &Limits::default(),
            &mut |_| ControlFlow::Continue(()),
        )
        .unwrap();
        assert_eq!(report.used_bytes, report.media_bytes, "{codecs}");
        assert!(decoded(&fixed) == decoded(&whole), "{codecs}");
    }
    std::fs::remove_dir_all(&folder).unwrap();
}
