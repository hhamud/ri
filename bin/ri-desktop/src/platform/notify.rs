pub fn ping() {
    #[cfg(test)]
    {
        TEST_PINGS.with(|count| count.set(count.get() + 1));
    }

    #[cfg(not(test))]
    platform_ping();
}

#[cfg_attr(test, allow(dead_code))]
fn platform_ping() {
    #[cfg(target_os = "macos")]
    {
        objc2_app_kit::NSBeep();
    }

    #[cfg(target_os = "linux")]
    linux_ping();
}

#[cfg(test)]
thread_local! {
    static TEST_PINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub fn take_pings() -> usize {
    TEST_PINGS.replace(0)
}

#[cfg(target_os = "linux")]
fn linux_ping() {
    use std::path::Path;

    if spawn_detached("canberra-gtk-play", &["--id=complete"]) {
        return;
    }
    for sound in THEME_SOUNDS {
        if Path::new(sound).exists() && spawn_player_any(FILE_PLAYERS, sound) {
            return;
        }
    }
    if let Some(tone) = tone_file() {
        spawn_player_any(
            &[("paplay", &[]), ("pw-play", &[]), ("aplay", &["-q"])],
            tone,
        );
    }
}

#[cfg(target_os = "linux")]
const THEME_SOUNDS: &[&str] = &[
    "/usr/share/sounds/freedesktop/stereo/complete.oga",
    "/usr/share/sounds/freedesktop/stereo/bell.oga",
];

#[cfg(target_os = "linux")]
const FILE_PLAYERS: &[(&str, &[&str])] = &[("paplay", &[]), ("pw-play", &[])];

#[cfg(target_os = "linux")]
fn spawn_detached(program: &str, args: &[&str]) -> bool {
    use std::process::{Command, Stdio};

    match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

#[cfg(target_os = "linux")]
fn spawn_player_any(players: &[(&str, &[&str])], path: &str) -> bool {
    players.iter().any(|(program, flags)| {
        let mut args: Vec<&str> = flags.to_vec();
        args.push(path);
        spawn_detached(program, &args)
    })
}

#[cfg(target_os = "linux")]
fn tone_file() -> Option<&'static str> {
    use std::sync::OnceLock;

    static TONE: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    TONE.get_or_init(|| {
        let path = std::env::temp_dir().join("ri-turn-complete.wav");
        std::fs::write(&path, tone_wav()).ok().map(|()| path)
    })
    .as_deref()
    .and_then(std::path::Path::to_str)
}

#[cfg(target_os = "linux")]
fn tone_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 44_100;
    const NOTE_MS: u32 = 90;
    const GAP_MS: u32 = 30;
    const NOTES: [(f32, u32); 2] = [(880.0, NOTE_MS), (1174.66, NOTE_MS)];

    let frames: u32 = NOTES.iter().map(|(_, ms)| ms).sum::<u32>() + GAP_MS;
    let total = SAMPLE_RATE / 1000 * frames;
    let mut samples: Vec<i16> = Vec::with_capacity(total as usize);
    for (frequency, milliseconds) in NOTES {
        let note = SAMPLE_RATE / 1000 * milliseconds;
        for frame in 0..note {
            let seconds = frame as f32 / SAMPLE_RATE as f32;
            let decay = (-seconds * 18.0).exp();
            let wave = (std::f32::consts::TAU * frequency * seconds).sin();
            samples.push((wave * decay * 0.25 * i16::MAX as f32) as i16);
        }
        let gap = SAMPLE_RATE / 1000 * GAP_MS;
        samples.extend(std::iter::repeat_n(0, gap as usize));
    }

    let data_len = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_fallback_cue_is_a_playable_wav() {
        let wav = tone_wav();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        let riff_len = u32::from_le_bytes(wav[4..8].try_into().unwrap());
        assert_eq!(
            riff_len as usize,
            wav.len() - 8,
            "RIFF size covers the file"
        );
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap());
        assert_eq!(
            data_len as usize,
            wav.len() - 44,
            "data size covers the samples"
        );
        assert_eq!(data_len % 2, 0, "16-bit mono frames are two bytes");
        assert!(wav.iter().skip(44).any(|byte| *byte != 0), "not silent");
    }
}
