use crate::category_selection::SelectionSet;
use crate::log;
use crate::media_type;
use crate::source_type;
use crate::sql;
use crate::sql::insert_season;
use crate::types::Channel;
use crate::types::EPG;
use crate::types::Season;
use crate::types::Source;
use crate::types::XtreamStatus;
use crate::utils::get_local_time;
use crate::utils::get_user_agent_from_source;
use anyhow::anyhow;
use anyhow::{Context, Result};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use chrono::DateTime;
use chrono::Local;
use chrono::NaiveDateTime;
use futures::future::join_all;
use reqwest::Client;
use rusqlite::Transaction;
use serde::Deserialize;
use serde::Serialize;
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;
use url::Url;

const GET_LIVE_STREAMS: &str = "get_live_streams";
const GET_VODS: &str = "get_vod_streams";
const GET_SERIES: &str = "get_series";
const GET_SERIES_INFO: &str = "get_series_info";
const GET_SERIES_CATEGORIES: &str = "get_series_categories";
const GET_LIVE_STREAM_CATEGORIES: &str = "get_live_categories";
const GET_VOD_CATEGORIES: &str = "get_vod_categories";
const GET_EPG: &str = "get_simple_data_table";
const LIVE_STREAM_EXTENSION: &str = "ts";
const NO_SEASON_NUMBER: i64 = -9999;

#[derive(Serialize, Deserialize, Clone, Debug)]
struct XtreamStream {
    #[serde(default)]
    stream_id: serde_json::Value,
    name: Option<String>,
    #[serde(default)]
    category_id: serde_json::Value,
    stream_icon: Option<String>,
    #[serde(default)]
    series_id: serde_json::Value,
    cover: Option<String>,
    container_extension: Option<String>,
    #[serde(default)]
    tv_archive: serde_json::Value,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
struct XtreamSeries {
    seasons: Vec<XtreamSeason>,
    episodes: HashMap<String, Vec<XtreamEpisode>>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct XtreamSeason {
    #[serde(default)]
    season_number: serde_json::Value,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    cover: Option<String>,
    #[serde(default)]
    cover_tmdb: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct XtreamEpisode {
    id: serde_json::Value,
    title: String,
    container_extension: String,
    #[serde(default)]
    episode_num: serde_json::Value,
    #[serde(default)]
    season: serde_json::Value,
    #[serde(default)]
    info: serde_json::Value,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
struct XtreamEpisodeInfo {
    movie_image: Option<String>,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
struct XtreamCategory {
    #[serde(default)]
    category_id: serde_json::Value,
    category_name: String,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
struct XtreamEPG {
    epg_listings: Vec<XtreamEPGItem>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct XtreamEPGItem {
    id: serde_json::Value,
    title: String,
    description: String,
    start_timestamp: serde_json::Value,
    stop_timestamp: serde_json::Value,
    now_playing: u8,
    has_archive: u8,
    start: String,
    end: String,
}

// Only static operation names and structural details belong in IPC or logs.
// In particular, reqwest errors may carry a URL, and Serde errors may quote
// arbitrary strings from the provider's JSON.
#[derive(Debug)]
struct XtreamApiError {
    operation: &'static str,
    detail: String,
    unsupported: bool,
}

impl fmt::Display for XtreamApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Xtream ({}): {}", self.operation, self.detail)
    }
}

impl std::error::Error for XtreamApiError {}

fn api_error(operation: &'static str, detail: impl Into<String>) -> XtreamApiError {
    XtreamApiError { operation, detail: detail.into(), unsupported: false }
}

pub(crate) fn diagnostic(error: &anyhow::Error) -> Option<String> {
    error.downcast_ref::<XtreamApiError>().map(ToString::to_string)
}

fn is_unsupported(error: &anyhow::Error) -> bool {
    error.downcast_ref::<XtreamApiError>().is_some_and(|e| e.unsupported)
}

fn build_xtream_url(source: &mut Source) -> Result<Url> {
    const SETUP: &str = "Serveradresse";
    let address = source.url.as_deref().map(str::trim).filter(|s| !s.is_empty())
        .ok_or_else(|| api_error(SETUP, "Serveradresse fehlt"))?;
    let mut url = if address.contains("://") {
        Url::parse(address)
    } else {
        Url::parse(&format!("http://{address}"))
    }.map_err(|error| api_error(SETUP, format!("Ungültige URL ({error})")))?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return Err(api_error(SETUP, "Eine HTTP- oder HTTPS-Adresse mit Host ist erforderlich").into());
    }
    let playlist_path = url.path().rsplit('/').next() == Some("get.php");
    if url.path().ends_with('/') || playlist_path {
        url.path_segments_mut().map_err(|_| api_error(SETUP, "Ungültiger API-Pfad"))?
            .pop().push("player_api.php");
    }
    // Keep custom endpoints and their parameters. Replace credentials and the
    // API action once, so a saved URL cannot override a new login or request.
    let params: Vec<_> = url.query_pairs()
        .filter(|(k, _)| !matches!(k.as_ref(), "username" | "password" | "action")
            && !(playlist_path && matches!(k.as_ref(), "type" | "output")))
        .map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    url.set_fragment(None);
    url.set_query(None);
    if !params.is_empty() {
        url.query_pairs_mut().extend_pairs(params);
    }
    source.url_origin = Some(url.origin().ascii_serialization());
    source.url = Some(url.to_string());
    let username = source.username.as_deref().filter(|s| !s.is_empty())
        .ok_or_else(|| api_error("Authentifizierung", "Benutzername fehlt"))?;
    let password = source.password.as_deref().filter(|s| !s.is_empty())
        .ok_or_else(|| api_error("Authentifizierung", "Passwort fehlt"))?;
    url.query_pairs_mut().append_pair("username", username).append_pair("password", password);
    Ok(url)
}

fn xtream_client(source: &Source) -> Result<Client> {
    let user_agent = reqwest::header::HeaderValue::from_str(&get_user_agent_from_source(source)?)
        .map_err(|_| api_error("HTTP-Client", "Ungültiger User-Agent"))?;
    Ok(Client::builder()
        .user_agent(user_agent)
        .connect_timeout(Duration::from_secs(15))
        // Reset on each successful read so large active downloads can finish.
        .read_timeout(Duration::from_secs(90))
        .build().map_err(|_| api_error("HTTP-Client", "Initialisierung fehlgeschlagen"))?)
}

const CATALOGS: [(u8, &str, &str); 3] = [
    (media_type::LIVESTREAM, GET_LIVE_STREAM_CATEGORIES, GET_LIVE_STREAMS),
    (media_type::MOVIE, GET_VOD_CATEGORIES, GET_VODS),
    (media_type::SERIE, GET_SERIES_CATEGORIES, GET_SERIES),
];

/// Fetch only category metadata, with no stream requests or SQLite access.
pub async fn analyze_categories(mut source: Source) -> Result<Vec<crate::types::ProviderCategory>> {
    let url = build_xtream_url(&mut source)?;
    let client = xtream_client(&source)?;
    let mut categories = Vec::new();
    let mut unavailable = None;
    for (media_type, action, _) in CATALOGS {
        match get_xtream_http_data::<Vec<XtreamCategory>>(&client, url.clone(), action).await {
            Ok(rows) => categories.extend(rows.into_iter().map(|c| category_for_analysis(c, media_type))),
            Err(error) if is_unsupported(&error) => {
                if let Some(message) = diagnostic(&error) {
                    log::log(message);
                }
                unavailable.get_or_insert(error);
            }
            Err(error) => return Err(error),
        }
    }
    if categories.is_empty() && let Some(error) = unavailable {
        return Err(error);
    }
    Ok(categories)
}

fn category_for_analysis(
    category: XtreamCategory,
    media_type: u8,
) -> crate::types::ProviderCategory {
    crate::types::ProviderCategory {
        name: Some(category.category_name),
        media_type,
        provider_category_id: category
            .category_id
            .as_str()
            .map(str::to_owned)
            .or_else(|| category.category_id.as_u64().map(|id| id.to_string())),
        entry_count: None,
    }
}

pub async fn get_xtream(mut source: Source, wipe: bool) -> Result<()> {
    let url = build_xtream_url(&mut source)?;
    let client = xtream_client(&source)?;
    let selections = match source.id {
        Some(id) => SelectionSet::load(&*sql::get_conn()?, id, source.source_type)?,
        None => SelectionSet::default(),
    };

    let requests = CATALOGS.into_iter()
        .filter(|(kind, _, _)| selections.includes_media_type(*kind))
        .map(|(kind, categories, streams)| {
            let client = &client;
            let url = url.clone();
            async move {
                let result = async {
                    let categories = get_xtream_http_data(client, url.clone(), categories).await?;
                    let streams = get_xtream_http_data(client, url, streams).await?;
                    Ok((streams, categories))
                }.await;
                (kind, result)
            }
        });
    let catalogs = join_all(requests).await;
    let mut db = sql::get_conn()?;
    let tx = db.transaction()?;
    if !wipe {
        source.id = Some(sql::create_or_find_source_by_name(&tx, &source)?);
    }
    import_catalogs(&tx, &source, wipe, catalogs)?;
    tx.commit().context("category import commit")
}

type Catalog = (Vec<XtreamStream>, Vec<XtreamCategory>);

fn import_catalogs(
    tx: &Transaction,
    source: &Source,
    wipe: bool,
    catalogs: Vec<(u8, Result<Catalog>)>,
) -> Result<()> {
    let id = source.id.context("Missing source ID")?;
    let selections = SelectionSet::load(tx, id, source.source_type)?;
    let mut available = Vec::new();
    let mut unavailable = None;
    for (kind, _, _) in CATALOGS {
        if selections.includes_media_type(kind) && !catalogs.iter().any(|(loaded, _)| *loaded == kind) {
            anyhow::bail!("Category selection changed during download. Please retry the import.");
        }
    }
    for (kind, result) in catalogs {
        if !selections.includes_media_type(kind) {
            continue;
        }
        match result {
            Ok(catalog) => available.push((kind, catalog)),
            Err(error) if is_unsupported(&error) && !selections.is_filtered() => {
                // Older providers can omit whole catalog types. A missing response
                // must never erase channels previously imported from that catalog.
                let already_imported: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM channels WHERE source_id=? AND media_type=? AND series_id IS NULL)",
                    (id, kind), |row| row.get(0)
                )?;
                if already_imported {
                    return Err(error);
                }
                if let Some(message) = diagnostic(&error) {
                    log::log(message);
                }
                unavailable.get_or_insert(error);
            }
            Err(error) => return Err(error),
        }
    }
    if available.iter().all(|(_, (streams, _))| streams.is_empty()) && let Some(error) = unavailable {
        return Err(error);
    }
    let preserve = if wipe {
        let preserve = sql::get_preserve(tx, id)?;
        sql::wipe(tx, id).context("category import wipe")?;
        preserve
    } else {
        Vec::new()
    };
    for (kind, (streams, categories)) in available {
        process_xtream(tx, streams, categories, source, kind, &selections)?;
    }
    if wipe {
        sql::restore_preserve(tx, id, preserve)?;
    }
    sql::analyze(tx)
}

async fn get_xtream_http_data<T>(client: &Client, mut url: Url, action: &'static str) -> Result<T>
where
    T: serde::de::DeserializeOwned,
{
    url.query_pairs_mut().append_pair("action", action);
    request_json(client, url, action).await
}

fn transport_error(operation: &'static str, err: reqwest::Error) -> XtreamApiError {
    let detail = if err.is_timeout() {
        "Zeitüberschreitung"
    } else if err.is_redirect() {
        "HTTP-Weiterleitung fehlgeschlagen"
    } else if err.is_connect() {
        "Verbindungsaufbau fehlgeschlagen"
    } else if err.is_body() || err.is_decode() {
        "HTTP-Antwort konnte nicht vollständig gelesen werden"
    } else {
        "HTTP-Anfrage fehlgeschlagen"
    };
    // ErrorKind is a fixed enumeration. Do not include an OS or TLS error's text.
    let mut cause = std::error::Error::source(&err);
    while let Some(error) = cause {
        if let Some(io) = error.downcast_ref::<std::io::Error>() {
            return api_error(operation, format!("{detail} ({:?})", io.kind()));
        }
        cause = error.source();
    }
    api_error(operation, detail)
}

async fn request_json<T: serde::de::DeserializeOwned>(
    client: &Client,
    url: Url,
    operation: &'static str,
) -> Result<T> {
    let response = client.get(url).send().await.map_err(|err| transport_error(operation, err))?;
    let status = response.status();
    if !status.is_success() {
        let mut err = api_error(operation, format!("HTTP {}", status.as_u16()));
        err.unsupported = matches!(status.as_u16(), 404 | 405 | 501);
        return Err(err.into());
    }
    let bytes = response.bytes().await.map_err(|err| transport_error(operation, err))?;
    let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    match body.iter().find(|c| !c.is_ascii_whitespace()) {
        None => {
            let mut err = api_error(operation, format!("HTTP {} mit leerer Antwort", status.as_u16()));
            err.unsupported = true;
            Err(err.into())
        }
        Some(b'<') => Err(api_error(operation, format!("HTTP {} enthält HTML/XML statt JSON", status.as_u16())).into()),
        _ => serde_json::from_slice(body).map_err(|error| {
            let reason = match error.classify() {
                serde_json::error::Category::Eof => "Unvollständiges JSON",
                serde_json::error::Category::Data => "Unerwartete JSON-Datenstruktur",
                _ => "Ungültiges JSON",
            };
            api_error(operation, format!("{reason} (Zeile {}, Spalte {})", error.line(), error.column())).into()
        })
    }
}

pub async fn check_authentication(mut source: Source) -> Result<()> {
    const AUTH: &str = "Authentifizierung";
    let url = build_xtream_url(&mut source)?;
    let client = xtream_client(&source)?;
    let data: serde_json::Value = request_json(&client, url, AUTH).await?;
    let user = data.get("user_info").and_then(|u| u.as_object())
        .ok_or_else(|| api_error(AUTH, "JSON-Antwort enthält kein user_info-Objekt"))?;
    let auth = user.get("auth").and_then(|v| v.as_bool().or_else(|| {
        match get_serde_json_u64(v) {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => None,
        }
    }));
    let status = user.get("status").and_then(|s| s.as_str()).unwrap_or_default().trim();
    let inactive = ["Banned", "Disabled", "Expired", "Inactive"]
        .into_iter().find(|s| status.eq_ignore_ascii_case(s));
    if let Some(inactive) = inactive {
        return Err(api_error(AUTH, format!("Kontostatus {inactive}")).into());
    }
    match auth {
        Some(true) => Ok(()),
        Some(false) => Err(api_error(AUTH, "Zugangsdaten abgelehnt (auth=0)").into()),
        None if status.eq_ignore_ascii_case("Active") => Ok(()),
        None => Err(api_error(AUTH, "JSON-Antwort enthält keinen gültigen Anmeldestatus").into()),
    }
}

fn process_xtream(
    tx: &Transaction,
    streams: Vec<XtreamStream>,
    cats: Vec<XtreamCategory>,
    source: &Source,
    stream_type: u8,
    selections: &SelectionSet,
) -> Result<()> {
    let id = source.id.context("Missing source ID")?;
    let cats: HashMap<String, String> = cats
        .into_iter()
        .filter_map(|category| get_serde_json_string(&category.category_id).map(|id| (id, category.category_name)))
        .collect();
    let mut groups = HashMap::new();
    for stream in streams {
        let provider_id = get_serde_json_string(&stream.category_id);
        if !selections.includes(stream_type, provider_id.as_deref()) {
            continue;
        }
        let category_name = get_cat_name(&cats, provider_id);
        // Keep accepting playlists with individual malformed stream records.
        let mut channel = match convert_xtream_live_to_channel(stream, source, stream_type, category_name) {
            Ok(channel) => channel,
            Err(error) => {
                log::log(format!("Skipping invalid Xtream stream: {error}"));
                continue;
            }
        };
        sql::set_channel_group_id(&mut groups, &mut channel, tx, &id).context("category import group")?;
        sql::insert_channel(tx, channel).context("category import channel")?;
    }
    Ok(())
}

fn get_cat_name(cats: &HashMap<String, String>, category_id: Option<String>) -> Option<String> {
    if category_id.is_none() {
        return None;
    }
    return cats.get(&category_id.unwrap()).map(|t| t.to_string());
}

fn convert_xtream_live_to_channel(
    stream: XtreamStream,
    source: &Source,
    stream_type: u8,
    category_name: Option<String>,
) -> Result<Channel> {
    let stream_id = get_serde_json_u64(&stream.stream_id);
    Ok(Channel {
        id: None,
        group: category_name.map(|x| x.trim().to_string()),
        image: stream
            .stream_icon
            .or(stream.cover)
            .map(|x| x.trim().to_string()),
        media_type: stream_type.clone(),
        name: stream.name.context("No name")?.trim().to_string(),
        source_id: source.id,
        url: if stream_type == media_type::SERIE {
            get_serde_json_string(&stream.series_id)
        } else {
            Some(get_url(
                stream_id.context("missing stream id")?.to_string(),
                source,
                stream_type,
                stream.container_extension,
            )?)
        },
        stream_id,
        favorite: false,
        group_id: None,
        series_id: None,
        tv_archive: get_serde_json_u64(&stream.tv_archive).map(|x| x == 1),
        season_id: None,
        episode_num: None,
        hidden: Some(false),
    })
}

fn get_url(
    stream_id: String,
    source: &Source,
    stream_type: u8,
    extension: Option<String>,
) -> Result<String> {
    let mut url = Url::parse(source.url_origin.as_deref().context("Missing server origin")?)?;
    let filename = format!("{stream_id}.{}", extension.as_deref().unwrap_or(LIVE_STREAM_EXTENSION));
    url.path_segments_mut()
        .map_err(|_| anyhow!("Invalid stream origin"))?
        .extend([
            get_media_type_string(stream_type)?,
            source.username.as_deref().context("Missing username")?,
            source.password.as_deref().context("Missing password")?,
            &filename,
        ]);
    Ok(url.into())
}

fn get_media_type_string(stream_type: u8) -> Result<&'static str> {
    match stream_type {
        media_type::LIVESTREAM => Ok("live"),
        media_type::MOVIE => Ok("movie"),
        media_type::SERIE => Ok("series"),
        _ => Err(anyhow!("Invalid stream_type")),
    }
}

pub async fn get_episodes(channel: Channel) -> Result<()> {
    let series_id = channel.url.context("no url")?.parse()?;
    if sql::series_has_episodes(series_id, channel.source_id.context("no source id")?)
        .unwrap_or_else(|e| {
            log::log(format!("{:?}", e));
            return false;
        })
    {
        return Ok(());
    }
    let mut source = sql::get_source_from_id(channel.source_id.context("no source id")?)?;
    let mut url = build_xtream_url(&mut source)?;
    let client = xtream_client(&source)?;
    url.query_pairs_mut()
        .append_pair("series_id", &series_id.to_string());
    let mut series =
        get_xtream_http_data::<XtreamSeries>(&client, url, GET_SERIES_INFO).await?;
    let mut episodes: Vec<XtreamEpisode> = series
        .episodes
        .into_values()
        .flat_map(|episode| episode)
        .collect();
    series
        .seasons
        .sort_by_key(|f| get_serde_json_i64(&f.season_number));
    let seasons: HashMap<i64, XtreamSeason> = series
        .seasons
        .iter()
        .filter_map(|x| get_serde_json_i64(&x.season_number).map(|y| (y, x.clone())))
        .collect();
    episodes.sort_by(|a, b| {
        get_serde_json_u64(&a.season)
            .cmp(&get_serde_json_u64(&b.season))
            .then_with(|| {
                get_serde_json_u64(&a.episode_num).cmp(&get_serde_json_u64(&b.episode_num))
            })
    });
    insert_episodes(&source, seasons, episodes, series_id, channel.image)?;
    Ok(())
}

fn insert_episodes(
    source: &Source,
    seasons: HashMap<i64, XtreamSeason>,
    episodes: Vec<XtreamEpisode>,
    series_id: u64,
    default_season_image: Option<String>,
) -> Result<()> {
    let mut seasons_db: HashMap<i64, i64> = HashMap::new();
    sql::do_tx(|tx| {
        for episode in episodes {
            match insert_episode(
                episode,
                source,
                tx,
                &mut seasons_db,
                &seasons,
                series_id,
                default_season_image.clone(),
            )
            .context("Failed to insert Xtream episode")
            {
                Ok(_) => (),
                Err(e) => {
                    log::log(format!("{:?}", e));
                    continue;
                }
            }
        }
        Ok(())
    })
}

fn insert_episode(
    episode: XtreamEpisode,
    source: &Source,
    tx: &Transaction,
    seasons_db: &mut HashMap<i64, i64>,
    seasons: &HashMap<i64, XtreamSeason>,
    series_id: u64,
    default_season_image: Option<String>,
) -> Result<()> {
    let season_number = get_serde_json_i64(&episode.season).unwrap_or(NO_SEASON_NUMBER);
    let season_id = seasons_db.get(&season_number);
    let season_id: i64 = match season_id {
        Some(s) => s.clone(),
        None => {
            let season = seasons
                .get(&season_number)
                .and_then(|f| {
                    xtream_season_to_season(f.clone(), source.id.unwrap(), series_id)
                        .with_context(|| "Failed to convert XtreamSeason to Season")
                        .inspect_err(|e| log::log(format!("{}", e)))
                        .ok()
                })
                .unwrap_or_else(|| {
                    create_makeshift_season(
                        season_number,
                        series_id,
                        source.id.unwrap(),
                        default_season_image,
                    )
                });
            let id = insert_season(tx, season)?;
            seasons_db.insert(season_number, id);
            id
        }
    };
    let episode = episode_to_channel(episode, &source, series_id, season_id)?;
    sql::insert_channel(&tx, episode)?;
    Ok(())
}

fn create_makeshift_season(
    number: i64,
    series_id: u64,
    source_id: i64,
    image: Option<String>,
) -> Season {
    Season {
        name: match number == NO_SEASON_NUMBER {
            true => "Uncategorized".to_string(),
            false => format!("Season {number}"),
        },
        series_id,
        season_number: number,
        source_id,
        image,
        ..Default::default()
    }
}

fn get_serde_json_string(value: &serde_json::Value) -> Option<String> {
    value
        .as_str()
        .map(|cid| cid.to_string())
        .or_else(|| value.as_u64().map(|cid| cid.to_string()))
        .map(|cid| cid.trim().to_string())
}

fn get_serde_json_u64(value: &serde_json::Value) -> Option<u64> {
    value
        .as_str()
        .and_then(|val| val.trim().parse::<u64>().ok())
        .or_else(|| value.as_u64())
}

fn get_serde_json_i64(value: &serde_json::Value) -> Option<i64> {
    value
        .as_str()
        .and_then(|val| val.trim().parse::<i64>().ok())
        .or_else(|| value.as_i64())
}

fn xtream_season_to_season(season: XtreamSeason, source_id: i64, series_id: u64) -> Result<Season> {
    let season_number = get_serde_json_i64(&season.season_number).context("no season number")?;
    Ok(Season {
        season_number,
        series_id,
        source_id,
        image: season.cover_tmdb.or(season.cover).or(season.overview),
        name: format!("Season {season_number}"),
        ..Default::default()
    })
}

fn episode_to_channel(
    episode: XtreamEpisode,
    source: &Source,
    series_id: u64,
    season_id: i64,
) -> Result<Channel> {
    Ok(Channel {
        id: None,
        group: None,
        image: serde_json::from_value::<XtreamEpisodeInfo>(episode.info)
            .map(|e| e.movie_image)
            .unwrap_or_default(),
        media_type: media_type::MOVIE,
        name: episode.title.trim().to_string(),
        source_id: source.id,
        url: Some(get_url(
            get_serde_json_string(&episode.id).context("no id")?,
            &source,
            media_type::SERIE,
            Some(episode.container_extension),
        )?),
        series_id: Some(series_id),
        episode_num: get_serde_json_i64(&episode.episode_num),
        season_id: Some(season_id),
        stream_id: None,
        group_id: None,
        favorite: false,
        tv_archive: None,
        hidden: Some(false),
    })
}

pub async fn get_epg(channel: Channel) -> Result<Vec<EPG>> {
    let mut source = sql::get_source_from_id(channel.source_id.context("no source id")?)?;
    let mut url = build_xtream_url(&mut source)?;
    let client = xtream_client(&source)?;
    let stream_id = channel.stream_id.context("No stream id")?.to_string();
    url.query_pairs_mut().append_pair("stream_id", &stream_id);
    let epg: XtreamEPG = get_xtream_http_data(&client, url, GET_EPG).await?;
    let url = get_timeshift_url_base(&source)?;
    let current_time = Local::now();
    let mut otv_epgs = Vec::new();
    for item in epg.epg_listings {
        let item = xtream_epg_to_epg(item, &url, &stream_id)?;
        if is_valid_epg(&item, &current_time)? {
            otv_epgs.push(item);
        }
    }
    Ok(otv_epgs)
}

fn is_valid_epg(epg: &EPG, now: &DateTime<Local>) -> Result<bool> {
    let epg_start_local = crate::utils::get_local_time(epg.start_timestamp)?;
    if epg_start_local < *now && !epg.has_archive && !epg.now_playing {
        return Ok(false);
    }
    Ok(true)
}

fn xtream_epg_to_epg(epg: XtreamEPGItem, url: &Url, stream_id: &str) -> Result<EPG> {
    let start_timestamp =
        get_serde_json_i64(&epg.start_timestamp).context("no valid start timestamp")?;
    Ok(EPG {
        epg_id: get_serde_json_string(&epg.id).context("no epg id")?,
        title: String::from_utf8(BASE64_STANDARD.decode(&epg.title)?)?,
        description: String::from_utf8(BASE64_STANDARD.decode(&epg.description)?)?,
        start_time: get_local_time(start_timestamp)?
            .format("%B %d, %H:%M")
            .to_string(),
        end_time: get_local_time(
            get_serde_json_i64(&epg.stop_timestamp).context("no valid end timestamp")?,
        )?
        .format("%B %d, %H:%M")
        .to_string(),
        start_timestamp,
        timeshift_url: if epg.has_archive == 1 {
            Some(get_timeshift_url(
                url.clone(),
                epg.start,
                epg.end,
                stream_id,
            )?)
        } else {
            None
        },
        has_archive: epg.has_archive == 1,
        now_playing: epg.now_playing == 1,
    })
}

fn get_timeshift_url_base(source: &Source) -> Result<Url> {
    let mut url = Url::parse(source.url_origin.as_ref().context("no origin")?)?;
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Can't mutate url"))?
        .extend(&["streaming", "timeshift.php"]);
    url.query_pairs_mut()
        .append_pair("username", source.username.as_ref().context("no username")?)
        .append_pair("password", source.password.as_ref().context("no password")?);
    Ok(url)
}

fn get_timeshift_url(mut url: Url, start: String, end: String, stream_id: &str) -> Result<String> {
    let start = NaiveDateTime::parse_from_str(&start, "%Y-%m-%d %H:%M:%S")?;
    let duration = NaiveDateTime::parse_from_str(&end, "%Y-%m-%d %H:%M:%S")?
        .signed_duration_since(start)
        .num_minutes()
        .to_string();
    let start = start.format("%Y-%m-%d:%H-%M").to_string();
    url.query_pairs_mut()
        .append_pair("stream", stream_id)
        .append_pair("start", &start)
        .append_pair("duration", &duration);
    Ok(url.to_string())
}

async fn get_status(source: &mut Source) -> Result<(i64, XtreamStatus)> {
    let url = build_xtream_url(source)?;
    let user_agent = get_user_agent_from_source(&source)?;
    let client = Client::builder().user_agent(user_agent).build()?;
    let data = client.get(url).send().await?.json::<XtreamStatus>().await?;
    Ok((source.id.context("no id")?, data))
}

pub async fn get_all_expiries() -> Result<HashMap<i64, i64>> {
    let mut sources = sql::get_sources_by_type(source_type::XTREAM)?;
    let to_await = sources.iter_mut().map(|source| get_status(source));
    let results: Vec<std::result::Result<(i64, XtreamStatus), anyhow::Error>> =
        join_all(to_await).await;
    let statuses: HashMap<i64, i64> = results
        .into_iter()
        .flatten()
        .filter_map(|(id, status)| {
            let exp_date = get_serde_json_i64(&status.user_info.exp_date)?;
            Some((id, exp_date))
        })
        .collect();
    Ok(statuses)
}

#[cfg(test)]
mod category_analysis_tests {
    use super::{XtreamCategory, category_for_analysis};
    use crate::media_type;
    use serde_json::json;

    #[test]
    fn preserves_names_and_ids_without_inventing_counts() {
        for media_type in [media_type::LIVESTREAM, media_type::MOVIE, media_type::SERIE] {
            for (id, expected) in [(json!(42), "42"), (json!("0042"), "0042")] {
                let category = category_for_analysis(
                    XtreamCategory {
                        category_id: id,
                        category_name: " DE | Movies ".to_string(),
                    },
                    media_type,
                );
                assert_eq!(category.name.as_deref(), Some(" DE | Movies "));
                assert_eq!(category.provider_category_id.as_deref(), Some(expected));
                assert_eq!(category.media_type, media_type);
                assert_eq!(category.entry_count, None);
                let value = serde_json::to_value(category).unwrap();
                assert_eq!(value.as_object().unwrap().len(), 4);
                assert!(value["entry_count"].is_null());
            }
        }
    }
}

#[cfg(test)]
mod selection_import_tests {
    use super::*;
    use crate::category_selection::{CategorySelection, replace, test_db};

    #[test]
    fn playback_keeps_the_port_and_encodes_credentials_as_path_segments() {
        let source: Source = serde_json::from_value(serde_json::json!({
            "name": "Test", "source_type": 2, "enabled": true,
            "url_origin": "http://example.invalid:8080", "username": "a/b", "password": "#?%"
        })).unwrap();
        let live = get_url("7".into(), &source, media_type::LIVESTREAM, None).unwrap();
        assert_eq!(live, "http://example.invalid:8080/live/a%2Fb/%23%3F%25/7.ts");
    }

    #[test]
    fn filters_before_xtream_conversion_and_group_insertion() {
        let mut conn = test_db();
        let tx = conn.transaction().unwrap();
        replace(
            &tx,
            2,
            vec![CategorySelection {
                media_type: media_type::SERIE,
                category_name: Some("Unrelated display name".to_string()),
                provider_category_id: Some("42".to_string()),
            }],
        )
        .unwrap();
        let source: Source = serde_json::from_value(serde_json::json!({
            "id": 2, "name": "Test", "source_type": 2, "enabled": true
        }))
        .unwrap();
        for media_type in [media_type::LIVESTREAM, media_type::SERIE] {
            let streams = serde_json::from_value(serde_json::json!([
                {"name":"Included", "category_id":42, "series_id":1},
                {"name":"Excluded", "category_id":"43", "series_id":2}
            ]))
            .unwrap();
            let cats = serde_json::from_value(serde_json::json!([
                {"category_id":"42", "category_name":"Renamed"},
                {"category_id":"43", "category_name":"Excluded group"}
            ]))
            .unwrap();
            let selections = SelectionSet::load(&tx, 2, source_type::XTREAM).unwrap();
            process_xtream(&tx, streams, cats, &source, media_type, &selections).unwrap();
        }
        assert_eq!(
            tx.query_row("SELECT COUNT(*) FROM channels", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            tx.query_row("SELECT name FROM groups", [], |row| row.get::<_, String>(0))
                .unwrap(),
            "Renamed"
        );
    }
}
