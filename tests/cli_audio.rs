use std::env;
use std::fs;
use std::process::{self, Command};

/// Builds a valid minimal 16-bit mono 22050 Hz PCM WAV file (0.1 s sine burst)
/// to exercise SDL_LoadWAV + SDL_ConvertAudioSamples -> 48 kHz stereo float32.
fn build_tiny_wav_bytes() -> Vec<u8> {
    let sample_rate: u32 = 22050;
    let num_channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let num_samples: usize = 2205; // 100 ms
    let data_bytes: u32 = (num_samples * 2) as u32;
    let byte_rate: u32 = sample_rate * (num_channels as u32) * (bits_per_sample as u32 / 8);
    let block_align: u16 = num_channels * (bits_per_sample / 8);
    let riff_size: u32 = 36 + data_bytes;

    let mut out = Vec::with_capacity((44 + data_bytes) as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&num_channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..num_samples {
        let phase = 2.0 * std::f64::consts::PI * 440.0 * (i as f64) / (sample_rate as f64);
        let sample = (phase.sin() * 12000.0) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

#[test]
fn cli_audio_bridge_headless_wav_mixing_looping_and_coexistence_with_gfx3d() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_audio_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());
    assert!(dir.join("os_bridge/audio.aware").is_file());
    assert!(dir.join("os_bridge/audio_bridge.h").is_file());
    assert!(dir.join("os_bridge/audio_bridge.c").is_file());

    let wav_path = dir.join("tiny.wav");
    fs::write(&wav_path, build_tiny_wav_bytes()).expect("failed to write tiny.wav");

    // Import BOTH os_bridge/audio.aware AND os_bridge/gfx3d.aware to prove zero KEY_*/window collisions
    let app_path = dir.join("audio_smoke.aware");
    fs::write(
        &app_path,
        r#"import "os_bridge/audio.aware";
import "os_bridge/gfx3d.aware";

fn main() -> Int r [Audio, Display, Input, OsFs] w [Audio, OsConsole] {
    let backend = gfx3d_backend_name();
    let key_ok = KEY_W == 26 && backend.len() > 0;
    if (!key_ok) {
        return 1;
    }

    // Idempotent init under SDL_AUDIODRIVER=dummy
    let ok1 = audio_init();
    let ok2 = audio_init();
    if (!ok1 || !ok2) {
        os_log("audio_init_fail", 1);
        return 2;
    }

    // Missing file returns -1 cleanly without crashing
    let missing = audio_load_wav("/nonexistent/aware_missing_sfx.wav");
    if (missing != -1) {
        os_log("audio_missing_unexpected", missing);
        return 3;
    }

    // Load valid WAV (22050 Hz mono 16-bit -> resampled to 48 kHz stereo float32)
    let clip = audio_load_wav("tiny.wav");
    if (clip < 0) {
        os_log("audio_load_fail", clip);
        return 4;
    }

    // Play two overlapping SFX voices + one looping music track
    let sfx1 = audio_play(clip, 0.85, false);
    let sfx2 = audio_play(clip, 0.65, false);
    let music = audio_play(clip, 0.5, true);
    if (sfx1 < 0 || sfx2 < 0 || music < 0 || sfx1 == sfx2 || sfx1 == music || sfx2 == music) {
        os_log("audio_play_fail", 1);
        return 5;
    }

    if (!audio_is_playing(music)) {
        os_log("audio_music_not_playing", 1);
        return 6;
    }

    // Per-voice & master volume adjustment + existing gfx3d_audio_beep coexistence
    audio_set_volume(sfx1, 0.4);
    audio_set_volume(music, 0.25);
    audio_set_master_volume(0.8);
    gfx3d_audio_beep(440.0, 10);

    // Stop single voice, verify stopped while looping track continues
    audio_stop(sfx1);
    if (audio_is_playing(sfx1) || !audio_is_playing(music)) {
        os_log("audio_stop_single_fail", 1);
        return 7;
    }

    // Stop all voices, verify music is stopped
    audio_stop_all();
    if (audio_is_playing(sfx2) || audio_is_playing(music)) {
        os_log("audio_stop_all_fail", 1);
        return 8;
    }

    // Unload clip and verify playback on unloaded handle returns -1
    audio_unload(clip);
    let after_unload = audio_play(clip, 1.0, false);
    if (after_unload != -1) {
        os_log("audio_after_unload_fail", after_unload);
        return 9;
    }

    // Safe double shutdown
    audio_shutdown();
    audio_shutdown();

    let key_still_ok = gfx3d_key_down(KEY_W) >= 0;
    if (!key_still_ok) {
        return 10;
    }
    os_log("audio_smoke_ok", 1);
    return 0;
}
"#,
    )
    .unwrap();

    let run_out = Command::new(bin)
        .args(["run", "audio_smoke.aware"])
        .current_dir(&dir)
        .env("SDL_AUDIODRIVER", "dummy")
        .env("SDL_VIDEODRIVER", "dummy")
        .env("CCACHE_DISABLE", "1")
        .output()
        .expect("failed to run audio_smoke.aware");

    let _ = fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&run_out.stdout);
    let stderr = String::from_utf8_lossy(&run_out.stderr);
    assert!(
        run_out.status.success(),
        "audio_smoke.aware failed: stdout=\n{stdout}\nstderr=\n{stderr}"
    );
    assert!(
        stdout.contains("[aware] audio_smoke_ok: 1"),
        "expected audio_smoke_ok: 1, got:\n{stdout}"
    );
    assert!(
        !stderr.contains("aware audio ("),
        "expected zero noisy audio error spam under SDL_AUDIODRIVER=dummy, got:\n{stderr}"
    );
}
