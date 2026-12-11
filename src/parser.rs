use once_cell::sync::Lazy;
use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Guess {
    Movie {
        title: String,
        year: Option<u32>,
    },
    Episode {
        series: String,
        season: u32,
        episode: u32,
        episode_end: Option<u32>,
        episode_title: Option<String>,
        year: Option<u32>,
    },
}

// S01E02, S1E2, s01.e02
static SEASON_EPISODE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\bS(19\d{2}|20\d{2}|\d{1,2})[\s._-]?E(\d{1,3})(?:[\s._-]?E(\d{1,3}))?\b")
        .unwrap()
});
// Four or more episode digits are ambiguous (for example, E0304).
// Check before parsing so a valid prefix cannot hide an invalid second episode.
static AMBIGUOUS_EPISODE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\bS(?:19\d{2}|20\d{2}|\d{1,2})[\s._-]?E(?:\d+[\s._-]?E)*\d{4,}\b").unwrap()
});
static EPISODE_SEQUENCE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\bS([0-9]+)[\s._-]?E([0-9]+)((?:[\s._-]?E[0-9]+)*)\b").unwrap());
static SEQUENCE_END: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)E([0-9]+)").unwrap());
static X_SEQUENCE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\b([0-9]+)x([0-9]+)((?:x[0-9]+)*)\b").unwrap());
static WORD_SEQUENCE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\bseason[\s._-]*([0-9]+)[\s._-]+episode[\s._-]*([0-9]+)\b").unwrap()
});
static UNSUPPORTED_CONTINUATION: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^[\s._]*(?:[-+&,][\s._]*(?:E(?:pisode)?[\s._]*)?[0-9]|E[0-9]|Episode[\s._]*[0-9]|x[0-9])").unwrap()
});
static GENERATED_PLACEHOLDER_TITLE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)^[\s._-]*Episode[\s._-]*(\d{1,3})$").unwrap());
// 1x02, 12x345
static SEASON_EPISODE_X: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\b(\d{1,2})x(\d{1,3})\b").unwrap());
// "Season 1 Episode 2"
static SEASON_EPISODE_WORDS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\bseason[\s._-]*(\d{1,2})[\s._-]+episode[\s._-]*(\d{1,3})\b").unwrap()
});
// A release year follows the title, optionally inside parentheses or brackets.
static YEAR: Lazy<Regex> = Lazy::new(|| Regex::new(r"[ (\[]((?:19|20)\d{2})$").unwrap());

// tags to strip once we know where the "junk" starts (resolution, codec, source, etc)
static JUNK_TAGS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?ix)
        \b(
            480p|720p|1080p|2160p|4k|uhd|hdr10?|dv|
            web[-._]?dl|webrip|web|bluray|blu-ray|bdrip|brrip|dvdrip|dvdscr|hdtv|hdrip|hdcam|cam|
            x264|x265|h264|h265|hevc|avc|xvid|divx|
            aac|ac3|dts|flac|mp3|atmos|
            [257]\.1|
            proper|repack|extended|remastered|unrated|directors[-._]?cut|
            yify|yts|rarbg|ettv|eztv
        )\b
    ",
    )
    .unwrap()
});

// Only unambiguous technical tags mark the end of an episode title.
static EPISODE_RELEASE_TAGS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b(?:480p|720p|1080p|2160p|web[ -]?dl|webrip|bluray|bdrip|hdtv|[hx][ -]?26[45]|hevc)\b")
        .unwrap()
});

/// Replace common filename separators (dots, underscores, extra dashes) with spaces
/// so parsing/regexes work on "words" rather than raw scene-style tokens.
fn normalize_separators(stem: &str) -> String {
    let mut s = stem.replace(['_', '.'], " ");
    // collapse runs of dashes used as separators (but keep single hyphenated words alone;
    // we don't try to be perfect here, this is a best-effort heuristic like mnamer's)
    s = s.replace(" - ", " ");
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_junk(s: &str) -> String {
    let cut = JUNK_TAGS.split(s).next().unwrap_or(s);
    cut.trim_matches(|c: char| matches!(c, '-' | ' ' | '.' | '(' | ')' | '[' | ']' | '{' | '}'))
        .to_string()
}

fn title_and_year(raw: &str) -> (String, Option<u32>) {
    let cleaned = strip_junk(raw);
    if let Some(captures) = YEAR.captures(&cleaned) {
        let title = clean_title(&cleaned[..captures.get(0).unwrap().start()]);
        if !title.is_empty() {
            return (title, captures[1].parse().ok());
        }
    }
    (clean_title(&cleaned), None)
}

fn clean_title(raw: &str) -> String {
    let cleaned = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '-' | '.' | ' ' | '(' | ')' | '[' | ']' | '{' | '}'))
        .to_string();
    // Title Case each word, but don't mangle words that are already
    // mixed-case (e.g. "McDonald") -- simple heuristic: capitalize first
    // letter of lowercase/uppercase-all words only.
    cleaned
        .split(' ')
        .map(|w| {
            let has_upper = w.chars().any(|c| c.is_uppercase());
            let has_lower = w.chars().any(|c| c.is_lowercase());
            let is_mixed_case = has_upper && has_lower;
            if is_mixed_case && w.len() > 1 {
                // Looks intentionally stylized (McDonald, iPhone) -- leave as-is
                w.to_string()
            } else {
                let mut c = w.chars();
                match c.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
                    None => w.to_string(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse a filename stem (no extension, no directory) into a best-effort guess
/// about whether it's a movie or a TV episode, extracting title/year/season/episode.
pub fn parse_filename(stem: &str) -> anyhow::Result<Guess> {
    let normalized = normalize_separators(stem);
    if let Some(marker) = AMBIGUOUS_EPISODE.find(&normalized) {
        anyhow::bail!(
            "ambiguous episode numbering '{}': use an explicit range such as S01E03-E04 if you mean episodes 3 through 4; file left unchanged",
            marker.as_str()
        );
    }
    validate_episode_sequence(&normalized)?;
    Ok(parse_guess(stem))
}

fn validate_episode_sequence(normalized: &str) -> anyhow::Result<()> {
    let markers: Vec<_> = EPISODE_SEQUENCE.captures_iter(normalized).collect();
    let x_markers: Vec<_> = X_SEQUENCE.captures_iter(normalized).collect();
    let word_markers: Vec<_> = WORD_SEQUENCE.captures_iter(normalized).collect();
    if markers.len() + x_markers.len() + word_markers.len() > 1 {
        anyhow::bail!("multiple season/episode markers are unsupported; use one same-season range such as S01E03-E04; file left unchanged");
    }
    if let Some(caps) = markers.first() {
        let season = caps[1].parse::<u32>().ok().filter(|year| {
            caps[1].len() <= 2 || (caps[1].len() == 4 && (1900..=2099).contains(year))
        });
        let start = caps[2].parse::<u32>().ok().filter(|_| caps[2].len() <= 3);
        let ends: Vec<_> = SEQUENCE_END.captures_iter(&caps[3]).collect();
        if season.is_none() || start.is_none() || ends.len() > 1 {
            anyhow::bail!("unsupported episode sequence '{}'; use a single episode or two explicit endpoints such as S01E03-E04; file left unchanged", &caps[0]);
        }
        if let Some(end) = ends.first() {
            let end: u32 = end[1]
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid episode range endpoint"))?;
            let start = start.unwrap();
            if end <= start {
                anyhow::bail!(
                    "episode range must end after it starts ('{}'); file left unchanged",
                    &caps[0]
                );
            }
            if end - start >= 10 {
                anyhow::bail!(
                    "episode range '{}' exceeds the 10-episode safety limit; file left unchanged",
                    &caps[0]
                );
            }
        }
        reject_continuation(&normalized[caps.get(0).unwrap().end()..], start.unwrap())?;
    }
    for caps in x_markers.iter().chain(word_markers.iter()) {
        if caps[1].len() > 2
            || caps[2].len() > 3
            || caps.get(3).is_some_and(|tail| !tail.as_str().is_empty())
        {
            anyhow::bail!("unsupported episode sequence '{}'; use a single episode or S01E03-E04 for a range; file left unchanged", &caps[0]);
        }
        let episode = caps[2]
            .parse::<u32>()
            .map_err(|_| anyhow::anyhow!("invalid episode number"))?;
        reject_continuation(&normalized[caps.get(0).unwrap().end()..], episode)?;
    }
    Ok(())
}

fn reject_continuation(tail: &str, episode: u32) -> anyhow::Result<()> {
    // TMDb sometimes supplies a temporary title such as "Episode 4". That
    // produces a valid filename like "Show - S02E04 - Episode 4", which must
    // remain parseable so it can be corrected after TMDb updates its metadata.
    if GENERATED_PLACEHOLDER_TITLE
        .captures(tail)
        .and_then(|caps| caps[1].parse::<u32>().ok())
        == Some(episode)
    {
        return Ok(());
    }
    let metadata_tail = tail.trim_start_matches([' ', '.', '_', '-']);
    if JUNK_TAGS
        .find(metadata_tail)
        .is_some_and(|tag| tag.start() == 0)
    {
        return Ok(());
    }
    if UNSUPPORTED_CONTINUATION.is_match(tail) {
        anyhow::bail!("unsupported episode sequence; use explicit endpoints such as S01E03-E04; file left unchanged");
    }
    Ok(())
}

fn parse_guess(stem: &str) -> Guess {
    let normalized = normalize_separators(stem);

    // Try episode patterns first, in order of specificity
    if let Some(caps) = SEASON_EPISODE.captures(&normalized) {
        return build_episode(
            &normalized,
            &caps[0],
            caps[1].parse().unwrap_or(1),
            caps[2].parse().unwrap_or(1),
            caps.get(3).and_then(|value| value.as_str().parse().ok()),
        );
    }
    if let Some(caps) = SEASON_EPISODE_WORDS.captures(&normalized) {
        return build_episode(
            &normalized,
            &caps[0],
            caps[1].parse().unwrap_or(1),
            caps[2].parse().unwrap_or(1),
            None,
        );
    }
    if let Some(caps) = SEASON_EPISODE_X.captures(&normalized) {
        return build_episode(
            &normalized,
            &caps[0],
            caps[1].parse().unwrap_or(1),
            caps[2].parse().unwrap_or(1),
            None,
        );
    }

    // Otherwise treat as a movie
    let (title, year) = title_and_year(&normalized);

    Guess::Movie {
        title: if title.is_empty() {
            normalized.trim().to_string()
        } else {
            title
        },
        year,
    }
}

fn build_episode(
    normalized: &str,
    marker: &str,
    season: u32,
    episode: u32,
    episode_end: Option<u32>,
) -> Guess {
    let idx = normalized.find(marker).unwrap_or(normalized.len());
    let (series, year) = title_and_year(&normalized[..idx]);
    let tail = &normalized[idx + marker.len()..];
    let episode_title = EPISODE_RELEASE_TAGS
        .split(tail)
        .next()
        .unwrap_or(tail)
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '[' | '('))
        .to_owned();
    let episode_title = (episode_end.is_none()
        && !GENERATED_PLACEHOLDER_TITLE.is_match(&episode_title)
        && strip_junk(&episode_title).chars().any(char::is_alphabetic))
    .then_some(episode_title);
    Guess::Episode {
        series: if series.is_empty() {
            normalized.trim().to_string()
        } else {
            series
        },
        season,
        episode,
        episode_end: episode_end.filter(|end| *end > episode),
        episode_title,
        year,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_reversed_repeated_and_unsupported_ranges() {
        for name in [
            "Show.S01E04-E03",
            "Show.S01E03E03",
            "Show.S01E01E02E03",
            "Show.S01E01-E02-E03",
            "Show.S01E03-04",
            "Show.S01E03+E04",
            "Show.S01E03-S02E04",
            "Show.S01E01-E11",
            "Show.1x03-04",
            "Show.Season.1.Episode.3-Episode.4",
            "Show.S123E01",
            "Show.1x03x04",
            "Show.1x03.1x04",
            "Show.1x0304",
            "Show.S01E03.1x04",
            "Show.Season.1.Episode.0304",
        ] {
            assert!(parse_filename(name).is_err(), "accepted {name}");
        }
    }

    #[test]
    fn accepts_safe_ranges_specials_and_normal_titles() {
        for name in [
            "Show.S01E01-E10",
            "Show.S00E01",
            "Show.S01E123-E124",
            "Show.S01E03.The.4th.Day",
            "Show.1x03.Pilot",
            "Show.Season.1.Episode.3.Pilot",
        ] {
            assert!(matches!(
                parse_filename(name).unwrap(),
                Guess::Episode { .. }
            ));
        }
    }

    #[test]
    fn parses_movie_with_year() {
        let g = parse_filename("The.Matrix.1999.1080p.BluRay.x264-GROUP").unwrap();
        assert_eq!(
            g,
            Guess::Movie {
                title: "The Matrix".to_string(),
                year: Some(1999)
            }
        );
    }

    #[test]
    fn parses_standard_episode() {
        let g = parse_filename("Breaking.Bad.S05E14.Ozymandias.720p.WEB-DL").unwrap();
        assert_eq!(
            g,
            Guess::Episode {
                series: "Breaking Bad".to_string(),
                season: 5,
                episode: 14,
                episode_end: None,
                episode_title: Some("Ozymandias".into()),
                year: None
            }
        );
    }

    #[test]
    fn episode_title_keeps_words_that_can_also_be_release_tags() {
        let guess = parse_filename("Show.S01E01.The.Web.1080p.WEB-DL").unwrap();
        assert!(matches!(
            guess,
            Guess::Episode { episode_title: Some(title), .. } if title == "The Web"
        ));
    }

    #[test]
    fn preserves_numeric_titles_and_extracts_only_the_trailing_release_year() {
        for (filename, expected_year) in [
            ("1923.S01E01", None),
            ("1923 (2022) S01E01", Some(2022)),
            ("1923.2022.S01E01", Some(2022)),
        ] {
            assert!(matches!(
                parse_filename(filename).unwrap(),
                Guess::Episode { series, year, .. } if series == "1923" && year == expected_year
            ));
        }
        assert_eq!(
            parse_filename("2001.A.Space.Odyssey.1968.1080p").unwrap(),
            Guess::Movie {
                title: "2001 A Space Odyssey".into(),
                year: Some(1968)
            }
        );
    }

    #[test]
    fn parses_year_based_season() {
        for name in [
            "Frontline.s2026e09.Scammed",
            "Frontline - s2026e09 - Scammed",
        ] {
            assert_eq!(
                parse_filename(name).unwrap(),
                Guess::Episode {
                    series: "Frontline".to_string(),
                    season: 2026,
                    episode: 9,
                    episode_end: None,
                    episode_title: Some("Scammed".into()),
                    year: None,
                }
            );
        }
        for name in [
            "Frontline.S2026E0304",
            "Frontline.S2026E09E08",
            "Frontline.S1234E09",
        ] {
            assert!(parse_filename(name).is_err(), "{name}");
        }
    }

    #[test]
    fn parses_x_style_episode() {
        let g = parse_filename("The Office 3x05 Business School").unwrap();
        assert_eq!(
            g,
            Guess::Episode {
                series: "The Office".to_string(),
                season: 3,
                episode: 5,
                episode_end: None,
                episode_title: Some("Business School".into()),
                year: None
            }
        );
    }

    #[test]
    fn parses_worded_episode() {
        let g = parse_filename("Fargo Season 2 Episode 1").unwrap();
        assert_eq!(
            g,
            Guess::Episode {
                series: "Fargo".to_string(),
                season: 2,
                episode: 1,
                episode_end: None,
                episode_title: None,
                year: None
            }
        );
    }

    #[test]
    fn movie_without_junk() {
        let g = parse_filename("Parasite (2019)").unwrap();
        assert_eq!(
            g,
            Guess::Movie {
                title: "Parasite".to_string(),
                year: Some(2019)
            }
        );
    }

    #[test]
    fn parses_multi_episode_range() {
        let guess = parse_filename("Show.Name.S01E03-E04.1080p").unwrap();
        assert_eq!(
            guess,
            Guess::Episode {
                series: "Show Name".to_string(),
                season: 1,
                episode: 3,
                episode_end: Some(4),
                episode_title: None,
                year: None,
            }
        );
    }

    #[test]
    fn rejects_ambiguous_packed_episode_numbers() {
        for name in [
            "Outlander.s01e0304",
            "Show.S01E03E0405",
            "Show.s01.e0304",
            "Show.S01E12345",
        ] {
            let error = parse_filename(name).unwrap_err().to_string();
            assert!(error.contains("ambiguous episode numbering"));
            assert!(error.contains("S01E03-E04"));
        }
    }

    #[test]
    fn preserves_valid_three_digit_episodes_and_explicit_ranges() {
        for name in ["Show.S01E123", "Show.S01E03E04", "Show.S01E03-E04"] {
            assert!(matches!(
                parse_filename(name).unwrap(),
                Guess::Episode { .. }
            ));
        }
    }

    #[test]
    fn accepts_generated_placeholder_episode_title() {
        assert_eq!(
            parse_filename("The Paper - s02e04 - Episode 4").unwrap(),
            Guess::Episode {
                series: "The Paper".to_string(),
                season: 2,
                episode: 4,
                episode_end: None,
                episode_title: None,
                year: None,
            }
        );
    }

    #[test]
    fn still_rejects_a_different_episode_as_an_implicit_continuation() {
        let error = parse_filename("Show.S01E03.Episode.4")
            .unwrap_err()
            .to_string();
        assert!(error.contains("unsupported episode sequence"));
    }

    #[test]
    fn accepts_hyphen_before_resolution_metadata() {
        assert_eq!(
            parse_filename("gua-designatedsurvivor.s02e22-1080p").unwrap(),
            Guess::Episode {
                series: "Gua-designatedsurvivor".to_string(),
                season: 2,
                episode: 22,
                episode_end: None,
                episode_title: None,
                year: None,
            }
        );
    }
}
