//! Full scan -> parse -> metadata -> plan -> apply -> log tests. Only metadata
//! is substituted; files and move operations are real, isolated temporary files.
use crate::cli::Args;
use crate::tmdb::{MetadataProvider, MovieMatch, SeasonEpisode, SeriesMatch};
use crate::workflow::run_with_client;
use anyhow::Result;
use clap::Parser as _;
use std::path::PathBuf;

struct Metadata {
    remove_before_beta: Option<PathBuf>,
    fail_alpha: bool,
    incomplete_season: bool,
}

impl MetadataProvider for Metadata {
    fn search_movie(&self, title: &str, year: Option<u32>) -> Result<Vec<MovieMatch>> {
        if title == "Beta" {
            if let Some(path) = &self.remove_before_beta {
                std::fs::remove_file(path)?;
            }
        }
        if self.fail_alpha && title == "Alpha" {
            anyhow::bail!("simulated metadata failure");
        }
        Ok(vec![MovieMatch {
            title: title.into(),
            year,
        }])
    }
    fn search_series(&self, name: &str) -> Result<Vec<SeriesMatch>> {
        let current = SeriesMatch {
            id: 1,
            name: name.into(),
            first_air_year: Some(2026),
        };
        if name == "Alice" {
            return Ok(vec![
                SeriesMatch {
                    id: 2,
                    name: name.into(),
                    first_air_year: Some(1976),
                },
                current,
            ]);
        }
        if name == "One Two Three Four Five" {
            return Ok(vec![
                SeriesMatch {
                    id: 3,
                    name: "Five Four Three Two One".into(),
                    first_air_year: Some(2026),
                },
                current,
            ]);
        }
        if name == "A Very Long Regional Name" {
            return Ok(vec![
                SeriesMatch {
                    name: "A Very Long Name".into(),
                    ..current.clone()
                },
                SeriesMatch {
                    id: 4,
                    name: "Original Series".into(),
                    ..current
                },
            ]);
        }
        if name == "Love And War" {
            return Ok(vec![SeriesMatch {
                name: "War and Love".into(),
                ..current
            }]);
        }
        if name == "One Two Three Four" {
            return Ok(vec![SeriesMatch {
                name: "One Two Three Four Five".into(),
                ..current
            }]);
        }
        Ok(vec![current])
    }
    fn series_aliases(&self, id: u64) -> Result<Vec<String>> {
        Ok(match id {
            4 => vec!["A Very Long Regional Name".into()],
            _ => Vec::new(),
        })
    }

    fn series_by_id(&self, series_id: u64) -> Result<Option<SeriesMatch>> {
        Ok((series_id == 1).then(|| SeriesMatch {
            id: series_id,
            name: "ID Selected Show".into(),
            first_air_year: Some(2026),
        }))
    }
    fn season_episodes(&self, series_id: u64, _: u32) -> Result<Vec<SeasonEpisode>> {
        Ok((1..=10)
            .map(|episode_number| SeasonEpisode {
                episode_number,
                name: if self.incomplete_season && episode_number == 4 {
                    "Episode 4".into()
                } else if series_id == 2 && episode_number == 1 {
                    "Pilot".into()
                } else {
                    format!("Title {episode_number}")
                },
                air_date: "2020-01-01".into(),
            })
            .collect())
    }
}

struct Fixture {
    directory: tempfile::TempDir,
}

#[test]
fn invalid_episode_range_is_logged_before_lookup_and_valid_episode_continues() {
    let f = Fixture::new();
    f.write("Show.S01E04-E03.mkv", b"bad range");
    f.write("Show.S01E05.mkv", b"good episode");
    let error = f
        .run(&[], &["Show.S01E04-E03.mkv", "Show.S01E05.mkv"])
        .unwrap_err();
    assert!(error.to_string().contains("1 file failed"));
    assert_eq!(
        std::fs::read(f.path("Show.S01E04-E03.mkv")).unwrap(),
        b"bad range"
    );
    assert_eq!(
        std::fs::read(f.path("Show - S01E05 - Title 5.mkv")).unwrap(),
        b"good episode"
    );
    assert_eq!(f.records()[0]["status"], "failed");
    assert_eq!(f.records()[1]["status"], "renamed");
}

#[test]
fn placeholder_title_is_accepted_and_can_be_updated_by_a_later_run() {
    let f = Fixture::new();
    f.write("Show.S01E04.mkv", b"episode");
    run_with_client(f.args(&[], &["Show.S01E04.mkv"]), |_, _| {
        Ok(Metadata {
            remove_before_beta: None,
            fail_alpha: false,
            incomplete_season: true,
        })
    })
    .unwrap();
    assert_eq!(
        std::fs::read(f.path("Show - S01E04 - Episode 4.mkv")).unwrap(),
        b"episode"
    );
    assert_eq!(f.records()[0]["status"], "renamed");
}

#[test]
fn batch_episode_lookup_requires_the_year_in_the_filename() {
    let f = Fixture::new();
    let matching = "Alice 2026 S01E01 The Cabbage Fairy.mkv";
    let unmatched = "Alice 2025 S01E01.mkv";
    f.write(matching, b"2026 episode");
    f.write(unmatched, b"unmatched episode");

    f.run(
        &[
            "--format-episode",
            "{series} ({year}) - S{season}E{episode_range} - {episode_title}{ext}",
        ],
        &[matching, unmatched],
    )
    .unwrap();

    assert_eq!(
        std::fs::read(f.path("Alice (2026) - S01E01 - Title 1.mkv")).unwrap(),
        b"2026 episode"
    );
    assert_eq!(
        std::fs::read(f.path(unmatched)).unwrap(),
        b"unmatched episode"
    );
    assert!(f
        .records()
        .iter()
        .any(|record| record["status"] == "skipped"));
}

#[test]
fn batch_prefers_ordered_exact_match_over_first_fuzzy_result() {
    let f = Fixture::new();
    let source = "One Two Three Four Five S01E01.mkv";
    f.write(source, b"episode");

    f.run(&[], &[source]).unwrap();

    assert!(f
        .path("One Two Three Four Five - S01E01 - Title 1.mkv")
        .exists());
}

#[test]
fn batch_word_overlap_preserves_word_order() {
    let f = Fixture::new();
    let reordered = "Love.and.War.S01E01.mkv";
    let partial = "One.Two.Three.Four.S01E01.mkv";
    f.write(reordered, b"unmatched");
    f.write(partial, b"matched");

    f.run(&[], &[reordered, partial]).unwrap();

    assert!(f.path(reordered).exists());
    assert!(f
        .path("One Two Three Four Five - S01E01 - Title 1.mkv")
        .exists());
}

#[test]
fn batch_skips_same_title_series_without_a_year_or_episode_title() {
    let f = Fixture::new();
    let source = "Alice S01E01.mkv";
    f.write(source, b"episode");

    f.run(&[], &[source]).unwrap();

    assert!(f.path(source).exists());
    assert_eq!(f.records()[0]["status"], "skipped");
}

#[test]
fn batch_prefers_a_provider_alias_over_word_overlap() {
    let f = Fixture::new();
    let source = "A Very Long Regional Name 2026 S01E01.mkv";
    f.write(source, b"episode");

    f.run(&[], &[source]).unwrap();

    assert!(f.path("Original Series - S01E01 - Title 1.mkv").exists());
}

#[test]
fn batch_uses_episode_title_only_when_it_resolves_the_series_tie() {
    let f = Fixture::new();
    let matching = "Alice.S01E01.Pilot.1080p.mkv";
    let tied = "Alice.S01E02.Title.2.1080p.mkv";
    let translated = "Alice.S01E01.La.Fée.aux.Choux.1080p.mkv";
    for source in [matching, tied, translated] {
        f.write(source, b"episode");
    }

    f.run(
        &[
            "--format-episode",
            "{series} ({year}) - S{season}E{episode_range} - {episode_title}{ext}",
        ],
        &[matching, tied, translated],
    )
    .unwrap();

    assert!(f.path("Alice (1976) - S01E01 - Pilot.mkv").exists());
    assert!(f.path(tied).exists());
    assert!(f.path(translated).exists());
}

#[test]
fn explicit_series_id_bypasses_name_search_and_uses_selected_series() {
    let f = Fixture::new();
    f.write("Wrong.Name.S01E05.mkv", b"episode");
    f.run(&["--series-id", "1"], &["Wrong.Name.S01E05.mkv"])
        .unwrap();
    assert_eq!(
        std::fs::read(f.path("ID Selected Show - S01E05 - Title 5.mkv")).unwrap(),
        b"episode"
    );
}

#[test]
fn unknown_explicit_series_id_leaves_file_unchanged() {
    let f = Fixture::new();
    f.write("Show.S01E05.mkv", b"episode");
    let error = f
        .run(&["--series-id", "999"], &["Show.S01E05.mkv"])
        .unwrap_err();
    assert!(error.to_string().contains("1 file failed"));
    assert_eq!(
        std::fs::read(f.path("Show.S01E05.mkv")).unwrap(),
        b"episode"
    );
    assert!(f.records()[0]["reason"]
        .as_str()
        .unwrap()
        .contains("no series exists with ID 999"));
}

#[test]
fn saved_series_mapping_bypasses_name_search() {
    let f = Fixture::new();
    f.write(
        "config.toml",
        br#"
        [[series_mappings]]
        title = "Wrong Name"
        episode_api = "tmdb"
        series_id = 1
        "#,
    );
    f.write("Wrong.Name.S01E05.mkv", b"episode");
    f.run(&[], &["Wrong.Name.S01E05.mkv"]).unwrap();
    assert_eq!(
        std::fs::read(f.path("ID Selected Show - S01E05 - Title 5.mkv")).unwrap(),
        b"episode"
    );
}

impl Fixture {
    fn new() -> Self {
        let result = Self {
            directory: tempfile::tempdir().unwrap(),
        };
        result.write("config.toml", b"");
        result
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }
    fn write(&self, name: &str, contents: &[u8]) {
        std::fs::write(self.path(name), contents).unwrap();
    }
    fn args(&self, flags: &[&str], names: &[&str]) -> Args {
        let mut args = vec![
            "mnamer-rs".into(),
            "--config".into(),
            self.path("config.toml").into_os_string(),
            "--api-key".into(),
            "test-only-key".into(),
            "--batch".into(),
            "--subtitles".into(),
            "--log".into(),
            self.path("report.jsonl").into_os_string(),
        ];
        args.extend(flags.iter().map(std::ffi::OsString::from));
        args.extend(names.iter().map(|name| self.path(name).into_os_string()));
        Args::parse_from(args)
    }
    fn args_without_key(&self, flags: &[&str], names: &[&str]) -> Args {
        let mut args = vec![
            "mnamer-rs".into(),
            "--config".into(),
            self.path("config.toml").into_os_string(),
            "--batch".into(),
        ];
        args.extend(flags.iter().map(std::ffi::OsString::from));
        args.extend(names.iter().map(|name| self.path(name).into_os_string()));
        Args::parse_from(args)
    }
    fn run(&self, flags: &[&str], names: &[&str]) -> Result<()> {
        run_with_client(self.args(flags, names), |_, _| {
            Ok(Metadata {
                remove_before_beta: None,
                fail_alpha: false,
                incomplete_season: false,
            })
        })
    }
    fn records(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.path("report.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

#[test]
fn tvmaze_episode_run_passes_an_optional_tmdb_key_to_the_client() {
    let f = Fixture::new();
    f.write("Show.S01E05.mkv", b"episode");
    run_with_client(
        f.args_without_key(
            &["--episode-api", "tvmaze", "--dry-run"],
            &["Show.S01E05.mkv"],
        ),
        |api_key, episode_api| {
            assert!(api_key.is_none());
            assert_eq!(episode_api, crate::cli::EpisodeApi::Tvmaze);
            Ok(Metadata {
                remove_before_beta: None,
                fail_alpha: false,
                incomplete_season: false,
            })
        },
    )
    .unwrap();
}

#[test]
fn series_search_does_not_need_a_media_target() {
    let f = Fixture::new();
    let args = Args::parse_from([
        "mnamer-rs",
        "--config",
        f.path("config.toml").to_str().unwrap(),
        "--episode-api",
        "tvmaze",
        "--search-series",
        "Show",
    ]);
    run_with_client(args, |api_key, episode_api| {
        assert!(api_key.is_none());
        assert_eq!(episode_api, crate::cli::EpisodeApi::Tvmaze);
        Ok(Metadata {
            remove_before_beta: None,
            fail_alpha: false,
            incomplete_season: false,
        })
    })
    .unwrap();
}

#[test]
fn cross_container_duplicates_rename_only_the_higher_resolution_with_subtitles() {
    let f = Fixture::new();
    for (name, bytes) in [
        ("Alpha.2026.1080p.mkv", b"high".as_slice()),
        ("Alpha.2026.720p.mp4", b"low"),
        ("Alpha.2026.1080p.en.srt", b"high subs"),
        ("Alpha.2026.720p.en.srt", b"low subs"),
    ] {
        f.write(name, bytes);
    }
    f.run(&[], &["Alpha.2026.1080p.mkv", "Alpha.2026.720p.mp4"])
        .unwrap();
    assert_eq!(std::fs::read(f.path("Alpha (2026).mkv")).unwrap(), b"high");
    assert_eq!(
        std::fs::read(f.path("Alpha (2026).en.srt")).unwrap(),
        b"high subs"
    );
    assert_eq!(
        std::fs::read(f.path("Alpha.2026.720p.mp4")).unwrap(),
        b"low"
    );
    assert_eq!(
        std::fs::read(f.path("Alpha.2026.720p.en.srt")).unwrap(),
        b"low subs"
    );
    assert!(!f.path("Alpha (2026).mp4").exists());
    let records = f.records();
    assert_eq!(records.len(), 4);
    assert_eq!(
        records.iter().filter(|r| r["status"] == "renamed").count(),
        2
    );
    assert_eq!(
        records.iter().filter(|r| r["status"] == "skipped").count(),
        2
    );
}

#[test]
fn subtitle_conflict_preserves_group_and_continues_with_next_video() {
    let f = Fixture::new();
    for name in ["Alpha.2026.mkv", "Alpha.2026.srt", "Beta.2026.mkv"] {
        f.write(name, name.as_bytes());
    }
    f.write("Alpha (2026).srt", b"existing subtitle");
    f.run(&[], &["Alpha.2026.mkv", "Beta.2026.mkv"]).unwrap();
    assert!(f.path("Alpha.2026.mkv").exists());
    assert!(f.path("Alpha.2026.srt").exists());
    assert!(!f.path("Alpha (2026).mkv").exists());
    assert_eq!(
        std::fs::read(f.path("Alpha (2026).srt")).unwrap(),
        b"existing subtitle"
    );
    assert!(f.path("Beta (2026).mkv").exists());
    let records = f.records();
    assert_eq!(records.len(), 3);
    assert_eq!(records[0]["status"], "skipped");
    assert_eq!(records[1]["status"], "skipped");
    assert_eq!(records[2]["status"], "renamed");
}

#[test]
fn failed_moves_and_rollback_are_logged_and_do_not_stop_other_groups() {
    for remove in ["Alpha.2026.srt", "Alpha.2026.mkv"] {
        let f = Fixture::new();
        for name in ["Alpha.2026.mkv", "Alpha.2026.srt", "Beta.2026.mkv"] {
            f.write(name, name.as_bytes());
        }
        let error = run_with_client(f.args(&[], &["Alpha.2026.mkv", "Beta.2026.mkv"]), |_, _| {
            Ok(Metadata {
                remove_before_beta: Some(f.path(remove)),
                fail_alpha: false,
                incomplete_season: false,
            })
        })
        .unwrap_err();
        assert!(error.to_string().contains("2 files failed"));
        assert!(!f.path("Alpha (2026).mkv").exists());
        if remove.ends_with("srt") {
            assert_eq!(
                std::fs::read(f.path("Alpha.2026.mkv")).unwrap(),
                b"Alpha.2026.mkv"
            );
        } else {
            assert!(f.path("Alpha.2026.srt").exists());
        }
        assert!(f.path("Beta (2026).mkv").exists());
        let records = f.records();
        assert_eq!(records.len(), 3);
        assert_eq!(records[0]["status"], "failed");
        assert_eq!(records[1]["status"], "failed");
        assert_eq!(records[2]["status"], "renamed");
    }
}

#[test]
fn metadata_failure_does_not_block_later_files() {
    let f = Fixture::new();
    f.write("Alpha.2026.mkv", b"alpha");
    f.write("Beta.2026.mkv", b"beta");
    assert!(
        run_with_client(f.args(&[], &["Alpha.2026.mkv", "Beta.2026.mkv"]), |_, _| {
            Ok(Metadata {
                remove_before_beta: None,
                fail_alpha: true,
                incomplete_season: false,
            })
        })
        .is_err()
    );
    assert_eq!(std::fs::read(f.path("Alpha.2026.mkv")).unwrap(), b"alpha");
    assert!(f.path("Beta (2026).mkv").exists());
    assert_eq!(f.records()[0]["status"], "failed");
    assert_eq!(f.records()[1]["status"], "renamed");
}

#[test]
fn dry_run_and_existing_log_never_modify_media() {
    let f = Fixture::new();
    f.write("Alpha.2026.mkv", b"alpha");
    f.write("Alpha.2026.srt", b"subtitle");
    f.run(&["--dry-run"], &["Alpha.2026.mkv"]).unwrap();
    assert_eq!(f.records().len(), 2);
    assert!(f.records().iter().all(|r| r["status"] == "dry_run"));
    let log_before = std::fs::read(f.path("report.jsonl")).unwrap();
    assert!(f.run(&[], &["Alpha.2026.mkv"]).is_err());
    assert_eq!(std::fs::read(f.path("report.jsonl")).unwrap(), log_before);
    assert_eq!(std::fs::read(f.path("Alpha.2026.mkv")).unwrap(), b"alpha");
    assert_eq!(
        std::fs::read(f.path("Alpha.2026.srt")).unwrap(),
        b"subtitle"
    );
    assert!(!f.path("Alpha (2026).mkv").exists());
}

#[cfg(unix)]
#[test]
fn configured_probe_and_cli_override_select_actual_height_without_filename_tags() {
    use std::os::unix::fs::PermissionsExt;
    for override_cli in [false, true] {
        let f = Fixture::new();
        let probe = f.path("fake probe");
        std::fs::write(&probe, "#!/bin/sh\nfor last do :; done\ncase \"$last\" in\n*.mkv) height=1080 ;;\n*) height=720 ;;\nesac\nprintf '{\"streams\":[{\"height\":%s,\"codec_name\":\"h264\"}]}' \"$height\"\n").unwrap();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let configured = if override_cli {
            f.path("missing-probe")
        } else {
            probe.clone()
        };
        f.write(
            "config.toml",
            format!(
                "ffprobe_path = {}\n",
                serde_json::to_string(&configured).unwrap()
            )
            .as_bytes(),
        );
        f.write("Alpha.2026.mkv", b"high");
        f.write("Alpha.2026.mp4", b"low");
        let flags = if override_cli {
            vec!["--ffprobe", probe.to_str().unwrap()]
        } else {
            vec![]
        };
        f.run(&flags, &["Alpha.2026.mkv", "Alpha.2026.mp4"])
            .unwrap();
        assert_eq!(std::fs::read(f.path("Alpha (2026).mkv")).unwrap(), b"high");
        assert_eq!(std::fs::read(f.path("Alpha.2026.mp4")).unwrap(), b"low");
        assert_eq!(f.records()[0]["status"], "renamed");
        assert_eq!(f.records()[1]["status"], "skipped");
    }
}
