//! Conservative, reusable M3U episode classification. Original metadata is never rewritten.
use crate::media_type;
use regex::Regex;
use std::sync::LazyLock;

static EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?P<title>.+?)\s+S\s*(?P<season>[0-9]{1,4})\s*E\s*(?P<episode>[0-9]{1,6})\s*$",
    )
    .unwrap()
});

#[derive(Debug, PartialEq, Eq)]
pub struct Episode {
    pub series_title: String,
    pub prefix: Option<String>,
    pub season: i64,
    pub episode: i64,
}
impl Episode {
    pub fn identity(&self) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}| {}", self.series_title),
            None => self.series_title.clone(),
        }
    }
}
pub fn parse_episode(name: &str) -> Option<Episode> {
    let caps = EPISODE.captures(name.trim())?;
    let title = caps["title"]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let season = caps["season"].parse().ok()?;
    let episode = caps["episode"].parse().ok()?;
    if episode == 0 {
        return None;
    }
    // Prefix extraction is separate from detection and is not restricted to DE/EN.
    let (prefix, series_title) = match title.split_once('|') {
        Some((prefix, title))
            if !prefix.trim().is_empty()
                && prefix.trim().len() <= 12
                && prefix
                    .trim()
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-')
                && !title.trim().is_empty() =>
        {
            (Some(prefix.trim().to_owned()), title.trim().to_owned())
        }
        _ => (None, title),
    };
    Some(Episode {
        series_title,
        prefix,
        season,
        episode,
    })
}
pub fn classify(name: &str, url: &str) -> (u8, Option<Episode>) {
    if let Some(episode) = parse_episode(name) {
        return (media_type::SERIE, Some(episode));
    }
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    (
        if path.ends_with(".mp4") || path.ends_with(".mkv") {
            media_type::MOVIE
        } else {
            media_type::LIVESTREAM
        },
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn equivalent_markers_and_numeric_order_metadata() {
        for marker in ["S01 E01", "S01E01", "S1 E1", "S1E1", "s 1\t e 1"] {
            let parsed = parse_episode(&format!("DE|  Andor (2022) {marker}")).unwrap();
            assert_eq!(parsed.series_title, "Andor (2022)");
            assert_eq!(parsed.prefix.as_deref(), Some("DE"));
            assert_eq!((parsed.season, parsed.episode), (1, 1));
            assert_eq!(parsed.identity(), "DE| Andor (2022)");
        }
        let parsed = parse_episode("FR| Test S12E123").unwrap();
        assert_eq!((parsed.season, parsed.episode), (12, 123));
        assert_eq!(parse_episode("Test S00 E05").unwrap().season, 0);
    }
    #[test]
    fn conservative_terminal_marker_only() {
        for name in [
            "The Series (1987)",
            "Season of the Witch",
            "S1 E1",
            "Movie S E",
            "Movie S01",
            "Movie E01",
            "Movie XS1E1",
            "Movie S1E",
            "Movie S1E0",
            "Movie S1E1 trailer",
            "Movie S01E01x",
        ] {
            assert_eq!(
                classify(name, "https://example.invalid/movie.mp4").0,
                media_type::MOVIE,
                "{name}"
            );
        }
        assert_eq!(
            classify("Live", "https://example.invalid/live.ts").0,
            media_type::LIVESTREAM
        );
    }
    #[test]
    fn whitespace_normalization_preserves_language_and_punctuation() {
        let a = parse_episode("DE|  Alice in Borderland  (2020) S01 E01").unwrap();
        let b = parse_episode("DE| Alice in Borderland (2020) S1E1").unwrap();
        assert_eq!(a.identity(), b.identity());
        assert_ne!(
            a.identity(),
            parse_episode("EN| Alice in Borderland (2020) S1E1")
                .unwrap()
                .identity()
        );
        assert_eq!(
            parse_episode("Friday the 13th: The Series (1987) S03 E20")
                .unwrap()
                .series_title,
            "Friday the 13th: The Series (1987)"
        );
    }
}
