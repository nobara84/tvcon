use crate::analysis_progress::{ProgressCallback, Reporter};
use std::io::Write;
use std::sync::LazyLock;
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader},
};

use anyhow::{Context, Result, bail};
use regex::{Captures, Regex};
use rusqlite::Transaction;
use types::{Channel, Source};

use crate::types::ChannelPreserve;
use crate::{
    log, media_type, source_type,
    sql::{self, set_channel_group_id},
    types::{self, ChannelHttpHeaders},
    utils::get_user_agent_from_source,
};

static NAME_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"tvg-name="(?P<name>[^"]*)""#).unwrap());
static NAME_REGEX_ALT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#",(?P<name>[^\n\r\t]*)"#).unwrap());
static ID_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"tvg-id="(?P<id>[^"]*)""#).unwrap());
static LOGO_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"tvg-logo="(?P<logo>[^"]*)""#).unwrap());
static GROUP_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"group-title="(?P<group>[^"]*)""#).unwrap());

static HTTP_ORIGIN_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"http-origin=(?P<origin>.+)"#).unwrap());
static HTTP_REFERRER_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"http-referrer=(?P<referrer>.+)"#).unwrap());
static HTTP_USER_AGENT_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"http-user-agent=(?P<user_agent>.+)"#).unwrap());

struct M3UProcessing {
    channel_line: Option<String>,
    channel_headers: Option<ChannelHttpHeaders>,
    channel_headers_set: bool,
    last_non_empty_line: Option<String>,
    groups: HashMap<String, i64>,
    source_id: i64,
    use_tvg_id: Option<bool>,
    line_count: usize,
    selections: crate::category_selection::SelectionSet,
}

/// Keeps only the pending entry and aggregated categories, never a playlist of channels.
#[derive(Default)]
struct CategoryAnalysis {
    analyzed_entries: u64,
    channel_line: Option<String>,
    last_line: Option<String>,
    categories: Vec<types::ProviderCategory>,
    indices: HashMap<(Option<String>, u8), usize>,
    use_tvg_id: Option<bool>,
}

impl CategoryAnalysis {
    fn line(&mut self, line: String) {
        if line.to_uppercase().starts_with("#EXTINF") {
            self.commit();
            self.channel_line = Some(line);
        } else if !line.trim().is_empty() && !line.starts_with('#') {
            self.last_line = Some(line);
        }
    }

    fn commit(&mut self) {
        let first = self.channel_line.take();
        let second = self.last_line.take();
        if let (Some(first), Some(second)) = (first, second) {
            // Import's converter validates names and classifies media. Keep the raw
            // group separately because import intentionally trims group names.
            let name = GROUP_REGEX
                .captures(&first)
                .and_then(|caps| caps.get(1).map(|group| group.as_str().to_string()));
            if let Ok(channel) = get_channel_from_lines(first, second, 0, self.use_tvg_id) {
                self.analyzed_entries += 1;
                let key = (name.clone(), channel.media_type);
                let index = *self.indices.entry(key).or_insert_with(|| {
                    let index = self.categories.len();
                    self.categories.push(types::ProviderCategory {
                        name,
                        media_type: channel.media_type,
                        provider_category_id: None,
                        entry_count: Some(0),
                    });
                    index
                });
                if let Some(count) = self.categories[index].entry_count.as_mut() {
                    *count += 1;
                }
            }
        }
    }
}

#[cfg(test)]
fn analyze_reader(
    reader: impl BufRead,
    use_tvg_id: Option<bool>,
) -> Result<Vec<types::ProviderCategory>> {
    analyze_reader_with_progress(reader, use_tvg_id, None, None)
}

fn analyze_reader_with_progress(
    mut reader: impl BufRead,
    use_tvg_id: Option<bool>,
    total_bytes: Option<u64>,
    callback: Option<ProgressCallback>,
) -> Result<Vec<types::ProviderCategory>> {
    let mut analysis = CategoryAnalysis {
        use_tvg_id,
        ..Default::default()
    };
    let mut reporter = Reporter::new(callback);
    let mut processed = 0;
    reporter.update("ANALYZING", 0, 0, total_bytes, 0, 0, true);
    let mut line = String::new();
    loop {
        let bytes = reader
            .read_line(&mut line)
            .map_err(|_| anyhow::anyhow!("Unable to read playlist"))?;
        if bytes == 0 {
            break;
        }
        processed += bytes as u64;
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        analysis.line(std::mem::take(&mut line));
        reporter.update(
            "ANALYZING",
            processed,
            processed,
            total_bytes,
            analysis.analyzed_entries,
            analysis.categories.len(),
            false,
        );
    }
    analysis.commit();
    reporter.update(
        "COMPLETE",
        processed,
        processed,
        total_bytes,
        analysis.analyzed_entries,
        analysis.categories.len(),
        true,
    );
    Ok(analysis.categories)
}

pub fn analyze_file(source: &Source) -> Result<Vec<types::ProviderCategory>> {
    analyze_file_with_progress(source, None)
}

pub fn analyze_file_with_progress(
    source: &Source,
    callback: Option<ProgressCallback>,
) -> Result<Vec<types::ProviderCategory>> {
    let path = source.url.as_ref().context("Missing playlist path")?;
    let file = File::open(path).map_err(|_| anyhow::anyhow!("Unable to open playlist"))?;
    let total = file.metadata().ok().map(|metadata| metadata.len());
    analyze_reader_with_progress(BufReader::new(file), source.use_tvg_id, total, callback)
}

pub async fn analyze_url(source: &Source) -> Result<Vec<types::ProviderCategory>> {
    analyze_url_with_progress(source, None).await
}

pub async fn analyze_url_with_progress(
    source: &Source,
    callback: Option<ProgressCallback>,
) -> Result<Vec<types::ProviderCategory>> {
    let mut reporter = Reporter::new(callback);
    reporter.update("DOWNLOADING", 0, 0, None, 0, 0, true);
    let user_agent = get_user_agent_from_source(source)?;
    let client = reqwest::Client::builder()
        .user_agent(user_agent)
        .build()
        .map_err(|_| anyhow::anyhow!("Unable to create playlist client"))?;
    let mut response = client
        .get(source.url.as_ref().context("Missing playlist URL")?)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| anyhow::anyhow!("Unable to download playlist"))?;
    let total = response.content_length();
    reporter.update("DOWNLOADING", 0, 0, total, 0, 0, true);
    let mut analysis = CategoryAnalysis {
        use_tvg_id: source.use_tvg_id,
        ..Default::default()
    };
    let mut pending = Vec::new();
    let mut received = 0;
    let mut processed = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Unable to read playlist response"))?
    {
        received += chunk.len() as u64;
        pending.extend_from_slice(&chunk);
        let consumed = analyze_pending_lines(&pending, &mut analysis)?;
        processed += consumed as u64;
        pending.drain(..consumed);
        reporter.update(
            "DOWNLOADING",
            processed,
            received,
            total,
            analysis.analyzed_entries,
            analysis.categories.len(),
            false,
        );
        // Yield even when the provider keeps returning immediately available chunks.
        tokio::task::yield_now().await;
    }
    reporter.update(
        "ANALYZING",
        processed,
        received,
        total,
        analysis.analyzed_entries,
        analysis.categories.len(),
        true,
    );
    if !pending.is_empty() {
        processed += pending.len() as u64;
        let line =
            String::from_utf8(pending).map_err(|_| anyhow::anyhow!("Invalid playlist encoding"))?;
        analysis.line(line.trim_end_matches('\r').to_string());
    }
    analysis.commit();
    reporter.update(
        "COMPLETE",
        processed,
        received,
        total,
        analysis.analyzed_entries,
        analysis.categories.len(),
        true,
    );
    Ok(analysis.categories)
}

fn analyze_pending_lines(pending: &[u8], analysis: &mut CategoryAnalysis) -> Result<usize> {
    let mut consumed = 0;
    for (index, byte) in pending.iter().enumerate() {
        if *byte == b'\n' {
            let line = std::str::from_utf8(&pending[consumed..index])
                .map_err(|_| anyhow::anyhow!("Invalid playlist encoding"))?;
            analysis.line(line.trim_end_matches('\r').to_string());
            consumed = index + 1;
        }
    }
    Ok(consumed)
}

pub fn read_m3u8(source: Source, wipe: bool) -> Result<()> {
    let path = match source.source_type {
        source_type::M3U_LINK => get_tmp_path(),
        _ => source.url.clone().context("no file path found")?,
    };
    let file = File::open(path).context("Failed to open m3u8 file")?;
    let reader = BufReader::new(file);
    let mut sql = sql::get_conn()?;
    import_reader(&mut sql, source, wipe, reader)
}

pub(crate) fn import_reader(
    sql: &mut rusqlite::Connection,
    mut source: Source,
    wipe: bool,
    reader: impl BufRead,
) -> Result<()> {
    let mut lines = reader.lines().enumerate();
    let mut channel_preserve: Vec<ChannelPreserve> = Vec::new();
    let tx = sql.transaction()?;
    if wipe {
        channel_preserve = sql::get_preserve(&tx, source.id.context("no source id")?)?;
        sql::wipe(&tx, source.id.context("no source id")?).context("category import wipe")?;
    } else {
        source.id = Some(sql::create_or_find_source_by_name(&tx, &source)?);
    }
    let mut processing = M3UProcessing {
        channel_headers: None,
        channel_headers_set: false,
        channel_line: None,
        groups: HashMap::new(),
        last_non_empty_line: None,
        source_id: source.id.context("no source id")?,
        use_tvg_id: source.use_tvg_id,
        line_count: 0,
        selections: crate::category_selection::SelectionSet::load(
            &tx,
            source.id.context("no source id")?,
            source.source_type,
        )?,
    };
    while let Some((c1, l1)) = lines.next() {
        processing.line_count = c1;
        let l1 = match l1.with_context(|| format!("Failed to process line {c1}")) {
            Ok(r) => r,
            Err(e) => {
                log::log(format!("{:?}", e));
                continue;
            }
        };
        let l1_upper = l1.to_uppercase();
        if l1_upper.starts_with("#EXTINF") {
            try_commit_channel(&mut processing, &tx)?;
            processing.channel_line = Some(l1);
            processing.channel_headers_set = false;
        } else if l1_upper.starts_with("#EXTVLCOPT") {
            if processing.channel_headers.is_none() {
                processing.channel_headers = Some(ChannelHttpHeaders {
                    ..Default::default()
                });
            }
            if set_http_headers(
                &l1,
                processing.channel_headers.as_mut().context("no headers")?,
            ) {
                processing.channel_headers_set = true;
            }
        } else if !l1.trim().is_empty() {
            processing.last_non_empty_line = Some(l1);
        }
    }
    try_commit_channel(&mut processing, &tx)?;
    tx.execute("DELETE FROM m3u_series WHERE source_id=? AND NOT EXISTS (SELECT 1 FROM channels WHERE channels.source_id=m3u_series.source_id AND channels.series_id=m3u_series.id AND channels.media_type=2)", [source.id.context("no source id")?])?;
    if wipe {
        sql::restore_preserve(&tx, source.id.context("no source id")?, channel_preserve)?;
    }
    sql::analyze(&tx)?;
    tx.commit().context("category import commit")?;
    Ok(())
}

fn try_commit_channel(processing: &mut M3UProcessing, tx: &Transaction) -> Result<()> {
    if let Some(channel) = processing.channel_line.take() {
        if !processing.channel_headers_set {
            processing.channel_headers = None;
        }
        commit_channel(
            channel,
            processing.last_non_empty_line.take(),
            &mut processing.groups,
            processing.channel_headers.take(),
            processing.source_id,
            processing.use_tvg_id,
            &tx,
            &processing.selections,
        )
        .with_context(|| {
            format!(
                "Failed to process channel ending at line {}",
                processing.line_count
            )
        })
        .or_else(|error| {
            if error.chain().any(|cause| cause.is::<rusqlite::Error>()) {
                return Err(error);
            }
            // Malformed playlist entries remain skippable; never log their content.
            log::log(format!(
                "Skipped malformed M3U entry at line {}",
                processing.line_count
            ));
            Ok(())
        })?;
    }
    Ok(())
}

fn commit_channel(
    channel_line: String,
    last_line: Option<String>,
    groups: &mut HashMap<String, i64>,
    headers: Option<ChannelHttpHeaders>,
    source_id: i64,
    use_tvg_id: Option<bool>,
    tx: &Transaction,
    selections: &crate::category_selection::SelectionSet,
) -> Result<()> {
    let exact_group = GROUP_REGEX
        .captures(&channel_line)
        .and_then(|caps| caps.get(1).map(|group| group.as_str().to_owned()));
    let (mut channel, episode) = get_channel_with_episode(
        channel_line,
        last_line.context("missing last line")?,
        source_id,
        use_tvg_id,
    )?;
    if !selections.includes(channel.media_type, exact_group.as_deref()) {
        return Ok(());
    }
    set_channel_group_id(groups, &mut channel, tx, &source_id).context("category import group")?;
    if channel.media_type == media_type::SERIE {
        let episode = episode.context("Missing episode metadata")?;
        crate::series_library::attach_episode(tx, &mut channel, episode)
            .context("category import series")?;
    }
    let channel_id = sql::insert_channel_with_id(tx, channel).context("category import channel")?;
    if let Some(mut headers) = headers {
        headers.channel_id = Some(channel_id);
        sql::insert_channel_headers(tx, headers)?;
    }
    Ok(())
}

pub async fn get_m3u8_from_link(source: Source, wipe: bool) -> Result<()> {
    let user_agent = get_user_agent_from_source(&source)?;
    let client = reqwest::Client::builder().user_agent(user_agent).build()?;
    let url = source.url.clone().context("Invalid source")?;
    let mut response = client
        .get(&url)
        .send()
        .await
        .context("category download request")?
        .error_for_status()
        .context("category download status")?;
    let mut file = std::fs::File::create(get_tmp_path()).context("category download cache")?;
    while let Some(chunk) = response.chunk().await.context("category download body")? {
        file.write_all(&chunk).context("category download cache")?;
    }
    read_m3u8(source, wipe)
}

fn get_tmp_path() -> String {
    let mut path = directories::ProjectDirs::from("de", "tvcon", "tvcon")
        .unwrap()
        .cache_dir()
        .to_owned();
    if !path.exists() {
        std::fs::create_dir_all(&path).unwrap();
    }
    path.push("get.m3u");
    return path.to_string_lossy().to_string();
}

fn extract_non_empty_capture(caps: Captures) -> Option<String> {
    caps.get(1)
        .map(|m| m.as_str().to_string())
        .filter(|s| !s.trim().is_empty())
}

fn set_http_headers(line: &str, headers: &mut ChannelHttpHeaders) -> bool {
    if let Some(origin) = HTTP_ORIGIN_REGEX
        .captures(&line)
        .and_then(extract_non_empty_capture)
    {
        headers.http_origin = Some(origin);
        return true;
    } else if let Some(referrer) = HTTP_REFERRER_REGEX
        .captures(&line)
        .and_then(extract_non_empty_capture)
    {
        headers.referrer = Some(referrer);
        return true;
    } else if let Some(user_agent) = HTTP_USER_AGENT_REGEX
        .captures(&line)
        .and_then(extract_non_empty_capture)
    {
        headers.user_agent = Some(user_agent);
        return true;
    }
    return false;
}

fn get_channel_from_lines(
    first: String,
    second: String,
    source_id: i64,
    use_tvg_id: Option<bool>,
) -> Result<Channel> {
    Ok(get_channel_with_episode(first, second, source_id, use_tvg_id)?.0)
}

fn get_channel_with_episode(
    first: String,
    mut second: String,
    source_id: i64,
    use_tvg_id: Option<bool>,
) -> Result<(Channel, Option<crate::series_parser::Episode>)> {
    second = second.trim().to_string();
    if second.is_empty() {
        bail!("second line is empty");
    }
    let name = NAME_REGEX
        .captures(&first)
        .and_then(extract_non_empty_capture)
        .or_else(|| {
            let id = || {
                ID_REGEX
                    .captures(&first)
                    .and_then(extract_non_empty_capture)
            };
            let name_alt = || {
                NAME_REGEX_ALT
                    .captures(&first)
                    .and_then(extract_non_empty_capture)
            };
            if let Some(true) = use_tvg_id {
                return id().or(name_alt());
            } else {
                return name_alt().or(id());
            }
        })
        .context("Couldn't find name from Name or ID")?;
    let group = GROUP_REGEX
        .captures(&first)
        .and_then(extract_non_empty_capture);
    let image = LOGO_REGEX
        .captures(&first)
        .and_then(extract_non_empty_capture);
    // Detection uses provider display metadata even when the user's display preference is tvg-id.
    let episode_title = NAME_REGEX
        .captures(&first)
        .and_then(extract_non_empty_capture)
        .or_else(|| {
            NAME_REGEX_ALT
                .captures(&first)
                .and_then(extract_non_empty_capture)
        })
        .unwrap_or_else(|| name.clone());
    let (media_type, episode) = crate::series_parser::classify(&episode_title, &second);
    let channel = Channel {
        id: None,
        name: name.trim().to_string(),
        group: group.map(|x| x.trim().to_string()),
        image: image.map(|x| x.trim().to_string()),
        url: Some(second.clone()),
        media_type,
        source_id: Some(source_id),
        series_id: None,
        group_id: None,
        favorite: false,
        stream_id: None,
        tv_archive: None,
        season_id: None,
        episode_num: episode.as_ref().map(|episode| episode.episode),
        hidden: Some(false),
    };
    Ok((channel, episode))
}

#[cfg(test)]
mod test_m3u {
    use std::{env, time::Instant};

    use crate::{
        m3u::{get_channel_from_lines, get_m3u8_from_link},
        types::Source,
    };

    use super::read_m3u8;

    #[test]
    fn test_get_channel_from_lines() {
        get_channel_from_lines(r#"#EXTINF:-1 tvg-id="Amazing Channel" tvg-name="Amazing Channel" tvg-logo="http://myurl.local/logos/amazing/amazing-1.png" group-title="The Best Channels"#.to_string()
       , r#"http://myurl.local/1234/1234/1234"#.to_string(), 0,Some(true)).unwrap();
        get_channel_from_lines(r#"#EXTINF:-1 tvg-id="Amazing Channel" tvg-name="" tvg-logo="http://myurl.local/logos/amazing/amazing-1.png" group-title="The Best Channels"#.to_string()
       , r#"http://myurl.local/1234/1234/1234"#.to_string(), 0, Some(true)).unwrap();
        assert!(get_channel_from_lines(r#"#EXTINF:-1 tvg-id="" tvg-name="" tvg-logo="http://myurl.local/logos/amazing/amazing-1.png" group-title="The Best Channels"#.to_string()
       , r#"http://myurl.local/1234/1234/1234"#.to_string(), 0, Some(true)).is_err());
        assert!(get_channel_from_lines(r#"#EXTINF:-1 tvg-id=" " tvg-name="" tvg-logo="http://myurl.local/logos/amazing/amazing-1.png" group-title="The Best Channels"#.to_string()
       , r#"http://myurl.local/1234/1234/1234"#.to_string(), 0, Some(true)).is_err());
        assert!(get_channel_from_lines(r#"#EXTINF:-1 tvg-id="Id Of Channel" tvg-name="Name Of Channel" tvg-logo="http://myurl.local/amazing/stuff.png" group-title="|EU| FRANCE HEVC",Alt Name Of Channel"#.to_string(), "http://myurl.local/1111/1111.ts".to_string(), 0, Some(true)).unwrap().name == "Name Of Channel");
        assert!(get_channel_from_lines(r#"#EXTINF:-1 tvg-id="Id Of Channel" tvg-name="" tvg-logo="http://myurl.local/amazing/stuff.png" group-title="|EU| FRANCE HEVC",Alt Name Of Channel"#.to_string(), "http://myurl.local/1111/1111.ts".to_string(), 0, Some(true)).unwrap().name == "Id Of Channel");
        assert!(get_channel_from_lines(r#"#EXTINF:-1 tvg-id="Id Of Channel" tvg-name="" tvg-logo="http://myurl.local/amazing/stuff.png" group-title="|EU| FRANCE HEVC",Alt Name Of Channel"#.to_string(), "http://myurl.local/1111/1111.ts".to_string(), 0, Some(false)).unwrap().name == "Alt Name Of Channel");
    }
}

#[cfg(test)]
mod category_analysis_tests {
    use super::analyze_reader;
    use crate::media_type;
    use std::io::Cursor;

    #[test]
    fn counts_groups_preserving_exact_names_and_media_types() {
        let playlist = concat!(
            "#EXTM3U\n",
            "#EXTINF:-1 group-title=\" DE | News \" tvg-name=\"One\",One\n",
            "https://example.invalid/live/1.ts\n",
            "#EXTINF:-1 group-title=\" DE | News \",Two\n",
            "https://example.invalid/live/2.ts\n",
            "#EXTINF:-1 group-title=\"EN\",Three\n",
            "https://example.invalid/live/3.ts\n",
            "#EXTINF:-1 group-title=\" DE | News \",Movie\n",
            "https://example.invalid/video.mp4\n",
            "#EXTINF:-1 group-title=\" DE | News \",Other Movie\n",
            "https://example.invalid/video.mkv"
        );
        let categories = analyze_reader(Cursor::new(playlist), None).unwrap();
        assert_eq!(categories.len(), 3);
        assert_eq!(categories[0].name.as_deref(), Some(" DE | News "));
        assert_eq!(categories[0].media_type, media_type::LIVESTREAM);
        assert_eq!(categories[0].entry_count, Some(2));
        assert_eq!(categories[1].name.as_deref(), Some("EN"));
        assert_eq!(categories[1].entry_count, Some(1));
        assert_eq!(categories[2].media_type, media_type::MOVIE);
        assert_eq!(categories[2].entry_count, Some(2));
        assert!(
            categories
                .iter()
                .all(|category| category.provider_category_id.is_none())
        );
    }

    #[test]
    fn minimal_and_malformed_entries_do_not_panic_or_reuse_urls() {
        let playlist = concat!(
            "#EXTM3U\n",
            "https://example.invalid/orphan.ts\n",
            "#EXTINF:-1 group-title=\"Missing URL\",Missing\n",
            "#EXTINF:-1,Minimal\r\n",
            "#EXTVLCOPT:http-user-agent=Test\r\n",
            "https://example.invalid/1.ts\r\n\r\n",
            "#EXTINF:-1\nhttps://example.invalid/2.ts\n",
            "#EXTINF:-1 group-title=\"Dangling\",Dangling\n"
        );
        let categories = analyze_reader(Cursor::new(playlist), Some(true)).unwrap();
        assert_eq!(categories.len(), 1);
        assert_eq!(categories[0].name, None);
        assert_eq!(categories[0].entry_count, Some(1));
        assert!(
            analyze_reader(Cursor::new("#EXTM3U\n"), None)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn invalid_encoding_returns_a_generic_error() {
        let error = analyze_reader(Cursor::new(vec![0xff, b'\n']), None).unwrap_err();
        assert_eq!(error.to_string(), "Unable to read playlist");
    }
}

#[cfg(test)]
mod selection_import_tests {
    use super::*;
    use crate::category_selection::{CategorySelection, SelectionSet, replace, test_db};

    #[test]
    fn excluded_entries_never_create_groups_channels_or_headers() {
        let mut conn = test_db();
        let tx = conn.transaction().unwrap();
        replace(
            &tx,
            1,
            vec![CategorySelection {
                media_type: media_type::MOVIE,
                category_name: Some(" Exact ".to_string()),
                provider_category_id: None,
            }],
        )
        .unwrap();
        let set = SelectionSet::load(&tx, 1, source_type::M3U).unwrap();
        let mut groups = HashMap::new();
        for (name, group, url) in [
            ("Excluded", "Other", "https://example.invalid/1.mp4"),
            ("Wrong media", " Exact ", "https://example.invalid/2.ts"),
            ("Trimmed group", "Exact", "https://example.invalid/3.mp4"),
            ("Included", " Exact ", "https://example.invalid/4.mkv"),
        ] {
            commit_channel(
                format!("#EXTINF:-1 group-title=\"{group}\",{name}"),
                Some(url.to_string()),
                &mut groups,
                if name == "Included" {
                    None
                } else {
                    Some(ChannelHttpHeaders::default())
                },
                1,
                None,
                &tx,
                &set,
            )
            .unwrap();
        }
        assert_eq!(
            tx.query_row("SELECT COUNT(*) FROM channels", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            tx.query_row("SELECT name FROM channels", [], |row| row
                .get::<_, String>(0))
                .unwrap(),
            "Included"
        );
        assert_eq!(
            tx.query_row("SELECT COUNT(*) FROM groups", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(groups.len(), 1);
        // Analysis is still complete even though this transaction has a filter.
        let result = analyze_reader(
            std::io::Cursor::new(
                "#EXTINF:-1 group-title=\"Other\",Other\nhttps://example.invalid/1.ts\n",
            ),
            None,
        )
        .unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name.as_deref(), Some("Other"));
        // Read-only analysis leaves the existing import transaction untouched.
        assert_eq!(
            tx.query_row("SELECT COUNT(*) FROM channels", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            tx.query_row("SELECT COUNT(*) FROM groups", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(crate::category_selection::get(&tx, 1).unwrap().len(), 1);
    }
    #[test]
    fn no_selection_still_inserts_all_valid_entries() {
        let mut conn = test_db();
        let tx = conn.transaction().unwrap();
        let set = SelectionSet::load(&tx, 1, source_type::M3U).unwrap();
        let mut groups = HashMap::new();
        for group in ["A", "B"] {
            commit_channel(
                format!("#EXTINF:-1 group-title=\"{group}\",{group}"),
                Some("https://example.invalid/live.ts".to_string()),
                &mut groups,
                None,
                1,
                None,
                &tx,
                &set,
            )
            .unwrap();
        }
        assert_eq!(
            tx.query_row("SELECT COUNT(*) FROM channels", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(groups.len(), 2);
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;
    use crate::analysis_progress::AnalysisProgress;
    use std::sync::{Arc, Mutex};
    #[test]
    fn progress_and_plain_analysis_have_identical_results_and_monotonic_counters() {
        let playlist = "#EXTM3U\r\n#EXTINF:-1 group-title=\" A \",One\r\nhttps://example.invalid/1.ts\r\n#EXTINF:-1 group-title=\"B\",Two\nhttps://example.invalid/2.mp4\n#EXTINF:-1,Broken\n";
        let plain = analyze_reader(std::io::Cursor::new(playlist), None).unwrap();
        let events = Arc::new(Mutex::new(Vec::<AnalysisProgress>::new()));
        let sink = events.clone();
        let result = analyze_reader_with_progress(
            std::io::Cursor::new(playlist),
            None,
            Some(playlist.len() as u64),
            Some(Box::new(move |event| sink.lock().unwrap().push(event))),
        )
        .unwrap();
        assert_eq!(result, plain);
        let events = events.lock().unwrap();
        assert_eq!(events.first().unwrap().phase, "ANALYZING");
        let final_event = events.last().unwrap();
        assert_eq!(final_event.phase, "COMPLETE");
        assert_eq!(final_event.processed_bytes, playlist.len() as u64);
        assert_eq!(final_event.percentage, Some(100.0));
        assert_eq!(final_event.analyzed_entries, 2);
        assert_eq!(final_event.category_count, 2);
        for pair in events.windows(2) {
            assert!(pair[0].processed_bytes <= pair[1].processed_bytes);
            assert!(pair[0].analyzed_entries <= pair[1].analyzed_entries);
            assert!(pair[0].category_count <= pair[1].category_count);
        }
    }
    #[test]
    fn chunk_boundaries_preserve_utf8_crlf_and_final_unterminated_entries() {
        let playlist = "#EXTM3U\n#EXTINF:-1 group-title=\"Über\",One\r\nhttps://example.invalid/1.ts\n#EXTINF:-1 group-title=\"B\",Two\nhttps://example.invalid/2.mkv";
        let plain = analyze_reader(std::io::Cursor::new(playlist), None).unwrap();
        let mut analysis = CategoryAnalysis::default();
        let mut pending = Vec::new();
        for byte in playlist.as_bytes() {
            pending.push(*byte);
            let consumed = analyze_pending_lines(&pending, &mut analysis).unwrap();
            pending.drain(..consumed);
        }
        analysis.line(String::from_utf8(pending).unwrap());
        analysis.commit();
        assert_eq!(analysis.categories, plain);
    }
}

#[cfg(test)]
mod native_series_tests {
    use super::*;
    use rusqlite::{Connection, params};
    fn database() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(r#"
        CREATE TABLE sources(id INTEGER PRIMARY KEY, source_type INTEGER);
        INSERT INTO sources VALUES(1,0),(2,2);
        CREATE TABLE groups(id INTEGER PRIMARY KEY,name TEXT,image TEXT,source_id INTEGER,media_type INTEGER,hidden INTEGER DEFAULT 0);
        CREATE UNIQUE INDEX index_group_unique ON groups(name,source_id);
        CREATE TABLE channels(id INTEGER PRIMARY KEY,name TEXT,group_id INTEGER,image TEXT,url TEXT,source_id INTEGER,
          media_type INTEGER,series_id INTEGER,favorite INTEGER,stream_id INTEGER,tv_archive INTEGER,season_id INTEGER,
          episode_num INTEGER,last_watched INTEGER,hidden INTEGER DEFAULT 0, UNIQUE(name,source_id,url,series_id,season_id));
        CREATE TABLE seasons(id INTEGER PRIMARY KEY,name TEXT,season_number INTEGER,series_id INTEGER,source_id INTEGER,image TEXT,
          UNIQUE(season_number,series_id,source_id));
        CREATE TABLE channel_http_headers(id INTEGER PRIMARY KEY,channel_id INTEGER UNIQUE,referrer TEXT,user_agent TEXT,http_origin TEXT,ignore_ssl INTEGER);
        "#).unwrap();
        conn.execute_batch(crate::category_selection::SCHEMA)
            .unwrap();
        conn.execute(
            "INSERT INTO source_category_selections VALUES(1,1,'Same',NULL)",
            [],
        )
        .unwrap();
        conn.execute_batch(crate::series_library::SCHEMA).unwrap();
        conn
    }
    fn source() -> Source {
        serde_json::from_value(
            serde_json::json!({"id":1,"name":"Test","source_type":0,"enabled":true}),
        )
        .unwrap()
    }
    #[test]
    fn legacy_catalogue_large_selection_save_and_import_rollback() {
        let mut conn = database();
        // Reproduce the on-disk migration-10 catalogue, not the edited SQL text.
        conn.execute_batch("DROP TABLE m3u_series; CREATE TABLE m3u_series(id INTEGER PRIMARY KEY,source_id INTEGER NOT NULL REFERENCES sources(id),name TEXT NOT NULL,image TEXT,UNIQUE(source_id,name)); PRAGMA foreign_keys=ON;").unwrap();
        let selections: Vec<_> = (0..5084)
            .flat_map(|i| {
                [1, 2].map(
                    move |media_type| crate::category_selection::CategorySelection {
                        category_name: Some(format!("Group {i}")),
                        media_type,
                        provider_category_id: None,
                    },
                )
            })
            .collect();
        {
            let tx = conn.transaction().unwrap();
            crate::category_selection::replace(&tx, 1, selections.clone()).unwrap();
            tx.commit().unwrap();
        }
        assert_eq!(
            crate::category_selection::get(&conn, 1).unwrap().len(),
            10168
        );
        let playlist = (0..5084).map(|i| format!("#EXTINF:-1 group-title=\"Group {i}\",Show {i} S01E01\nhttps://example.invalid/{i}.mp4\n")).collect::<String>();
        let failure =
            import_reader(&mut conn, source(), true, std::io::Cursor::new(&playlist)).unwrap_err();
        assert!(failure.chain().any(|e| e.is::<rusqlite::Error>()));
        assert_eq!(
            crate::category_selection::get(&conn, 1).unwrap().len(),
            10168
        );
        {
            let tx = conn.transaction().unwrap();
            crate::series_library::upgrade_catalogue(&tx).unwrap();
            tx.commit().unwrap();
        }
        import_reader(&mut conn, source(), true, std::io::Cursor::new(&playlist)).unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM channels WHERE media_type=2",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            5084
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM m3u_series", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            5084
        );
        conn.execute_batch("CREATE TRIGGER fail_import BEFORE INSERT ON channels BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        assert!(import_reader(&mut conn, source(), true, std::io::Cursor::new(&playlist)).is_err());
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM channels", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            5084
        );
        assert!(
            crate::category_selection::get(&conn, 1)
                .unwrap()
                .into_iter()
                .collect::<std::collections::HashSet<_>>()
                == selections.into_iter().collect()
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            0
        );
    }
    #[test]
    #[ignore = "Explicit private database copy and cached playlist required"]
    fn private_copy_import_diagnostic() {
        let path = std::env::var("TVCON_TEST_DB_COPY").unwrap();
        assert!(path.starts_with("/tmp/tvcon-save-debug-"));
        let playlist = std::env::var("TVCON_TEST_PLAYLIST").unwrap();
        let mut conn = Connection::open(path).unwrap();
        let source = conn
            .query_row(
                "SELECT * FROM sources WHERE id=1",
                [],
                crate::sql::row_to_source,
            )
            .unwrap();
        let before = crate::category_selection::get(&conn, 1).unwrap();
        {
            let tx = conn.transaction().unwrap();
            crate::category_selection::replace(&tx, 1, before.clone()).unwrap();
            tx.commit().unwrap();
        }
        crate::sql::migrate(&mut conn).unwrap();
        let file = File::open(playlist).unwrap();
        if let Err(error) = import_reader(&mut conn, source, true, BufReader::new(file)) {
            panic!("{}", crate::category_error("import", error));
        }
        assert!(crate::category_selection::get(&conn, 1).unwrap() == before);
        println!(
            "Private-copy import passed; selections preserved; version={}",
            conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap()
        );
    }
    fn filters() -> types::Filters {
        types::Filters {
            source_ids: vec![1],
            media_types: Some(vec![2]),
            view_type: 0,
            page: 1,
            query: None,
            series_id: None,
            group_id: None,
            use_keywords: false,
            sort: 0,
            season: None,
            hidden_categories: false,
        }
    }
    #[test]
    fn analysis_import_group_identity_and_queries_agree() {
        let entries = [
            ("DE|  Andor  (2022) S02 E12", "Same", "a.mp4"),
            ("DE| Andor (2022) S01 E10", "Same", "b.mp4"),
            ("DE| Andor (2022) S01 E02", "Same", "c.mkv"),
            ("Normal Movie", "Same", "movie.mp4"),
            ("Excluded S1E1", "Other", "excluded.mp4"),
        ];
        let playlist = entries
            .iter()
            .map(|(name, group, url)| {
                format!(
                    "#EXTINF:-1 group-title=\"{group}\",{name}\nhttps://example.invalid/{url}\n"
                )
            })
            .collect::<String>();
        let analysis = analyze_reader(std::io::Cursor::new(playlist), None).unwrap();
        assert_eq!(
            analysis
                .iter()
                .find(|c| c.name.as_deref() == Some("Same") && c.media_type == 2)
                .unwrap()
                .entry_count,
            Some(3)
        );
        assert_eq!(
            analysis
                .iter()
                .find(|c| c.name.as_deref() == Some("Same") && c.media_type == 1)
                .unwrap()
                .entry_count,
            Some(1)
        );
        let mut conn = database();
        let tx = conn.transaction().unwrap();
        let selections =
            crate::category_selection::SelectionSet::load(&tx, 1, source_type::M3U).unwrap();
        assert!(selections.includes(2, Some("Same"))); // legacy selection migrated
        let mut groups = HashMap::new();
        for (name, group, url) in entries {
            commit_channel(
                format!("#EXTINF:-1 group-title=\"{group}\",{name}"),
                Some(format!("https://example.invalid/{url}")),
                &mut groups,
                None,
                1,
                None,
                &tx,
                &selections,
            )
            .unwrap();
        }
        assert_eq!(
            tx.query_row("SELECT count(*) FROM m3u_series", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            tx.query_row("SELECT count(*) FROM groups", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            tx.query_row("SELECT count(*) FROM channels", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            4
        );
        tx.commit().unwrap();
        let cards = crate::series_library::search(&conn, filters()).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].name, "DE| Andor (2022)");
        let seasons = crate::series_library::seasons(&conn, &cards[0], 1).unwrap();
        assert_eq!(
            seasons.iter().map(|s| s.number).collect::<Vec<_>>(),
            vec![1, 2]
        );
        let episodes = crate::series_library::episodes(&conn, &cards[0], seasons[0].id, 1).unwrap();
        assert_eq!(
            episodes
                .iter()
                .map(|c| c.episode_num.unwrap())
                .collect::<Vec<_>>(),
            vec![2, 10]
        );
        assert!(episodes[0].url.as_ref().unwrap().ends_with("c.mkv"));
        assert_eq!(episodes[0].media_type, media_type::SERIE);
        let mut favorites = filters();
        favorites.view_type = crate::view_type::FAVORITES;
        assert!(
            crate::series_library::search(&conn, favorites.clone())
                .unwrap()
                .is_empty()
        );
        conn.execute("UPDATE m3u_series SET favorite=1 WHERE id=?", [cards[0].id])
            .unwrap();
        assert_eq!(
            crate::series_library::search(&conn, favorites)
                .unwrap()
                .len(),
            1
        );
        assert!(!episodes[0].favorite); // A series favorite never changes an episode favorite.
        let mut query = filters();
        query.query = Some("Andor".into());
        assert_eq!(
            crate::series_library::search(&conn, query).unwrap().len(),
            1
        );
        let mut query = filters();
        query.query = Some("Does not exist".into());
        assert!(
            crate::series_library::search(&conn, query)
                .unwrap()
                .is_empty()
        );
        let mut query = filters();
        query.group_id = Some(999);
        assert!(
            crate::series_library::search(&conn, query)
                .unwrap()
                .is_empty()
        );
        let mut other = cards[0].clone();
        other.source_id = 2;
        assert!(crate::series_library::seasons(&conn, &other, 1).is_err());
        assert!(
            crate::series_library::episodes(&conn, &cards[0], 999, 1)
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn original_tvg_id_and_stream_title_survive_detection() {
        let (channel, episode) = get_channel_with_episode(
            "#EXTINF:-1 tvg-id=\"123\",Andor S1E5".into(),
            "https://example.invalid/episode.mp4".into(),
            1,
            Some(true),
        )
        .unwrap();
        assert_eq!(channel.name, "123");
        assert_eq!(channel.media_type, 2);
        assert_eq!(episode.unwrap().series_title, "Andor");
    }
    #[test]
    fn duplicate_episode_headers_keep_the_original_channel_identity() {
        let mut conn = database();
        let tx = conn.transaction().unwrap();
        let selections = crate::category_selection::SelectionSet::default();
        let mut groups = HashMap::new();
        let line = "#EXTINF:-1,Show S1E1";
        let url = "https://example.invalid/episode.mp4";
        commit_channel(
            line.into(),
            Some(url.into()),
            &mut groups,
            None,
            1,
            None,
            &tx,
            &selections,
        )
        .unwrap();
        tx.execute(
            "INSERT INTO m3u_series(source_id,name,group_key) VALUES(1,'Other','')",
            [],
        )
        .unwrap();
        commit_channel(
            line.into(),
            Some(url.into()),
            &mut groups,
            Some(ChannelHttpHeaders {
                user_agent: Some("Synthetic test agent".into()),
                ..Default::default()
            }),
            1,
            None,
            &tx,
            &selections,
        )
        .unwrap();
        assert_eq!(
            tx.query_row("SELECT count(*) FROM channels", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        let linked: i64 = tx
            .query_row("SELECT channel_id FROM channel_http_headers", [], |r| {
                r.get(0)
            })
            .unwrap();
        let channel: i64 = tx
            .query_row("SELECT id FROM channels", [], |r| r.get(0))
            .unwrap();
        assert_eq!(linked, channel);
    }
    #[test]
    fn grouping_and_favorites_survive_refresh() {
        let mut conn = database();
        let tx = conn.transaction().unwrap();
        for group in [" Provider  Group ", "Provider Group", "Different Group"] {
            let (mut channel, episode) = get_channel_with_episode(
                format!("#EXTINF:-1 group-title=\"{group}\",Show S1E2"),
                "https://example.invalid/2.mp4".into(),
                1,
                None,
            )
            .unwrap();
            crate::series_library::attach_episode(&tx, &mut channel, episode.unwrap()).unwrap();
            sql::insert_channel(&tx, channel).unwrap();
        }
        assert_eq!(
            tx.query_row("SELECT count(*) FROM m3u_series", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        tx.execute("UPDATE m3u_series SET favorite=1", []).unwrap();
        sql::wipe(&tx, 1).unwrap();
        let (mut channel, episode) = get_channel_with_episode(
            "#EXTINF:-1 group-title=\"Provider Group\",Show S1E2".into(),
            "https://example.invalid/2.mp4".into(),
            1,
            None,
        )
        .unwrap();
        crate::series_library::attach_episode(&tx, &mut channel, episode.unwrap()).unwrap();
        sql::insert_channel(&tx, channel).unwrap();
        tx.commit().unwrap();
        let cards = crate::series_library::search(&conn, filters()).unwrap();
        assert_eq!(cards.len(), 1);
        assert!(cards[0].favorite);
    }
    #[test]
    fn bounded_catalogue_and_episode_pages_are_disjoint() {
        let mut conn = database();
        let tx = conn.transaction().unwrap();
        for index in 1..=75 {
            let (mut channel, episode) = get_channel_with_episode(
                format!("#EXTINF:-1,Series {index} S1E1"),
                format!("https://example.invalid/{index}.mp4"),
                1,
                None,
            )
            .unwrap();
            crate::series_library::attach_episode(&tx, &mut channel, episode.unwrap()).unwrap();
            sql::insert_channel(&tx, channel).unwrap();
        }
        tx.commit().unwrap();
        let mut query = filters();
        let a = crate::series_library::search(&conn, query.clone()).unwrap();
        query.page = 2;
        let b = crate::series_library::search(&conn, query.clone()).unwrap();
        query.page = 3;
        let c = crate::series_library::search(&conn, query).unwrap();
        assert_eq!((a.len(), b.len(), c.len()), (36, 36, 3));
        assert!(
            a.iter()
                .all(|item| !b.iter().any(|next| item.id == next.id))
        );
        conn.execute(
            "UPDATE channels SET hidden=1 WHERE series_id=?",
            params![a[0].id],
        )
        .unwrap();
        assert_eq!(
            crate::series_library::search(&conn, filters()).unwrap()[0].id,
            a[1].id
        );
    }
}
