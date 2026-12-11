use std::process::Command;

const EPISODE_FORMAT: &str =
    "format_episode = \"{series} - s{season}e{episode} - {episode_title}{ext}\"\n";

fn correction(stem: &str) -> String {
    format!(
        r#"[[episode_corrections]]
source_stem = "{stem}"
series = "Archive Sample"
season = 2026
episode = 9
episode_title = "Fixture Episode"
"#
    )
}

#[test]
fn parse_only_reports_bad_episode_and_continues_without_api_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "").unwrap();
    let bad = dir.path().join("Outlander.S01E0304.mkv");
    let good = dir.path().join("Outlander.S01E03E04.mkv");
    std::fs::write(&bad, "bad").unwrap();
    std::fs::write(&good, "good").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mnamer-rs"))
        .args(["--parse-only", "--config"])
        .arg(config)
        .arg(&bad)
        .arg(&good)
        .env_remove("TMDB_API_KEY")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("ambiguous episode numbering"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("S01E03-E04"));
    assert_eq!(std::fs::read(bad).unwrap(), b"bad");
    assert_eq!(std::fs::read(good).unwrap(), b"good");
}

#[test]
fn invalid_config_exits_cleanly_before_renaming() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "batch = not-a-boolean").unwrap();
    let video = dir.path().join("Alpha.2026.mkv");
    std::fs::write(&video, "video").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mnamer-rs"))
        .arg("--config")
        .arg(config)
        .arg(&video)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid config"));
    assert_eq!(std::fs::read(video).unwrap(), b"video");
}

#[test]
fn saved_episode_correction_renames_without_key_and_preserves_reruns() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "{EPISODE_FORMAT}{}",
            correction("Archive.Sample.S44E09.Fixture.Episode")
        ),
    )
    .unwrap();
    let source = dir.path().join("Archive.Sample.S44E09.Fixture.Episode.mkv");
    let destination = dir
        .path()
        .join("Archive Sample - s2026e09 - Fixture Episode.mkv");
    std::fs::write(&source, b"original video").unwrap();
    let run = |path: &std::path::Path, dry_run: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mnamer-rs"));
        command
            .args(["--batch", "--config"])
            .arg(&config)
            .arg(path)
            .env_remove("TMDB_API_KEY");
        if dry_run {
            command.arg("--dry-run");
        }
        command.output().unwrap()
    };
    let preview = run(&source, true);
    assert!(preview.status.success(), "{:?}", preview);
    assert!(source.exists());
    assert!(!destination.exists());
    let renamed = run(&source, false);
    assert!(renamed.status.success(), "{:?}", renamed);
    assert!(!source.exists());
    assert_eq!(std::fs::read(&destination).unwrap(), b"original video");
    let rerun = run(&destination, false);
    assert!(rerun.status.success(), "{:?}", rerun);
    assert!(String::from_utf8_lossy(&rerun.stdout).contains("saved episode correction"));
    assert_eq!(std::fs::read(&destination).unwrap(), b"original video");

    let unrelated = dir.path().join("Archive.Sample.S44E08.Other.mkv");
    std::fs::write(&unrelated, b"other video").unwrap();
    let output = run(&unrelated, false);
    assert!(!output.status.success()); // No key: normal provider lookup still applies.
    assert!(!String::from_utf8_lossy(&output.stdout).contains("saved episode correction"));
    assert_eq!(std::fs::read(unrelated).unwrap(), b"other video");
}

#[test]
fn conflicting_saved_episode_corrections_leave_source_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let duplicated = correction("Archive.Sample.S44E09.Fixture.Episode");
    std::fs::write(&config, format!("{EPISODE_FORMAT}{duplicated}{duplicated}")).unwrap();
    let source = dir.path().join("Archive.Sample.S44E09.Fixture.Episode.mkv");
    std::fs::write(&source, b"video").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mnamer-rs"))
        .args(["--batch", "--config"])
        .arg(config)
        .arg(&source)
        .env_remove("TMDB_API_KEY")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("multiple saved episode corrections"));
    assert_eq!(std::fs::read(source).unwrap(), b"video");
}

#[cfg(unix)]
#[test]
fn saved_correction_changes_exact_enumerated_case_for_video_and_subtitles() {
    for force_copy in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        let original = "Archive Sample - S2026E09 - Fixture Episode";
        let corrected = "Archive Sample - s2026e09 - Fixture Episode";
        std::fs::write(&config, format!("{EPISODE_FORMAT}{}", correction(original))).unwrap();
        let source = dir.path().join(format!("{original}.mkv"));
        for (extension, bytes) in [(".mkv", b"video".as_slice()), (".en.srt", b"subtitle")] {
            std::fs::write(dir.path().join(format!("{original}{extension}")), bytes).unwrap();
        }
        let corrected_alias = dir.path().join(format!("{corrected}.mkv"));
        let input = if force_copy && corrected_alias.exists() {
            &corrected_alias
        } else {
            &source
        };
        let run = |dry: bool, log: &str| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_mnamer-rs"));
            command
                .args(["--batch", "--subtitles", "--config"])
                .arg(&config)
                .arg("--log")
                .arg(dir.path().join(log))
                .arg(input)
                .env_remove("TMDB_API_KEY");
            if force_copy {
                command.arg("--force-copy");
            }
            if dry {
                command.arg("--dry-run");
            }
            let output = command.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            let log = std::fs::read_to_string(dir.path().join(log)).unwrap();
            log.lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let names = || {
            std::fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>()
        };
        let preview = run(true, "preview.jsonl");
        assert_eq!(preview.len(), 2);
        assert!(preview.iter().all(|record| record["status"] == "dry_run"));
        assert!(names().contains(&format!("{original}.mkv").into()));
        assert!(names().contains(&format!("{original}.en.srt").into()));

        let applied = run(false, "applied.jsonl");
        assert_eq!(applied.len(), 2);
        assert!(applied.iter().all(|record| record["status"] == "renamed"));
        let names = names();
        assert!(!names.contains(&format!("{original}.mkv").into()));
        assert!(!names.contains(&format!("{original}.en.srt").into()));
        assert!(names.contains(&format!("{corrected}.mkv").into()));
        assert!(names.contains(&format!("{corrected}.en.srt").into()));
        assert!(!names
            .iter()
            .any(|name| name.to_string_lossy().starts_with(".mnamer-case-")));
        assert_eq!(
            std::fs::read(dir.path().join(format!("{corrected}.mkv"))).unwrap(),
            b"video"
        );
        assert_eq!(
            std::fs::read(dir.path().join(format!("{corrected}.en.srt"))).unwrap(),
            b"subtitle"
        );
    }
}
