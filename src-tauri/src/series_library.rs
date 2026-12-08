//! Small M3U catalogue; episodes remain single channel records.
use crate::{
    series_parser::Episode,
    sql,
    types::{Channel, Filters, Season},
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, params, params_from_iter};
use serde::{Deserialize, Serialize};
pub const SCHEMA: &str = r#"
CREATE TABLE m3u_series (
 id INTEGER PRIMARY KEY,
 source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
 name TEXT NOT NULL, group_key TEXT NOT NULL, image TEXT, favorite INTEGER NOT NULL DEFAULT 0, UNIQUE(source_id, name, group_key)
);
CREATE INDEX index_series_episodes ON channels(source_id, series_id, season_id, episode_num, id);
CREATE INDEX index_series_category ON channels(source_id, series_id, group_id, hidden);
DROP INDEX index_group_unique;
CREATE UNIQUE INDEX index_group_unique ON groups(name, source_id, COALESCE(media_type,-1));
INSERT INTO source_category_selections(source_id, media_type, category_name, provider_category_id)
 SELECT old.source_id, 2, old.category_name, NULL FROM source_category_selections old
 JOIN sources src ON src.id = old.source_id
 WHERE src.source_type IN (0,1) AND old.media_type = 1
 AND NOT EXISTS (SELECT 1 FROM source_category_selections current
   WHERE current.source_id = old.source_id AND current.media_type = 2
   AND current.category_name IS old.category_name);
"#;
// Migration 10 was shipped locally with this catalogue shape. Never rely on
// editing an already applied migration to upgrade an existing database.
pub const LEGACY_SCHEMA: &str = r#"
CREATE TABLE m3u_series (
 id INTEGER PRIMARY KEY,
 source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
 name TEXT NOT NULL, image TEXT, UNIQUE(source_id,name)
);
CREATE INDEX index_series_episodes ON channels(source_id,series_id,season_id,episode_num,id);
CREATE INDEX index_series_category ON channels(source_id,series_id,group_id,hidden);
DROP INDEX index_group_unique;
CREATE UNIQUE INDEX index_group_unique ON groups(name,source_id,media_type);
INSERT INTO source_category_selections(source_id,media_type,category_name,provider_category_id)
 SELECT old.source_id,2,old.category_name,NULL FROM source_category_selections old
 JOIN sources src ON src.id=old.source_id WHERE src.source_type IN(0,1) AND old.media_type=1
 AND NOT EXISTS(SELECT 1 FROM source_category_selections current
 WHERE current.source_id=old.source_id AND current.media_type=2
 AND current.category_name IS old.category_name);
"#;

pub(crate) fn upgrade_catalogue(tx: &Transaction) -> rusqlite_migration::HookResult {
    let columns = tx
        .prepare("PRAGMA table_info(m3u_series)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !columns.iter().any(|c| c == "group_key") {
        // Preserve catalogue IDs referenced by channels and seasons.
        tx.execute_batch(
            r#"
        CREATE TABLE m3u_series_upgrade (
         id INTEGER PRIMARY KEY,
         source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
         name TEXT NOT NULL, group_key TEXT NOT NULL, image TEXT,
         favorite INTEGER NOT NULL DEFAULT 0, UNIQUE(source_id,name,group_key)
        );
        INSERT INTO m3u_series_upgrade(id,source_id,name,group_key,image)
          SELECT s.id,s.source_id,s.name,COALESCE((SELECT g.name FROM channels c
           JOIN groups g ON g.id=c.group_id WHERE c.source_id=s.source_id
           AND c.series_id=s.id ORDER BY c.id LIMIT 1),''),s.image FROM m3u_series s;
        DROP TABLE m3u_series;
        ALTER TABLE m3u_series_upgrade RENAME TO m3u_series;
        "#,
        )?;
        let groups = tx
            .prepare("SELECT id,group_key FROM m3u_series")?
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, group) in groups {
            let normalized = group.split_whitespace().collect::<Vec<_>>().join(" ");
            tx.execute(
                "UPDATE m3u_series SET group_key=? WHERE id=?",
                params![normalized, id],
            )?;
        }
    } else if !columns.iter().any(|c| c == "favorite") {
        tx.execute_batch("ALTER TABLE m3u_series ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0;")?;
    }
    tx.execute_batch("DROP INDEX index_group_unique; CREATE UNIQUE INDEX index_group_unique ON groups(name,source_id,COALESCE(media_type,-1));")?;
    Ok(())
}

pub fn attach_episode(tx: &Transaction, channel: &mut Channel, episode: Episode) -> Result<()> {
    let source = channel.source_id.context("Missing episode source")?;
    let name = episode.identity();
    let group = channel
        .group
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    tx.execute("INSERT INTO m3u_series(source_id,name,group_key,image) VALUES (?,?,?,?) ON CONFLICT(source_id,name,group_key) DO UPDATE SET image = COALESCE(excluded.image,m3u_series.image)", params![source,name,group,channel.image])?;
    let series_id: u64 = tx.query_row(
        "SELECT id FROM m3u_series WHERE source_id=? AND name=? AND group_key=?",
        params![source, name, group],
        |r| r.get(0),
    )?;
    let season_id = sql::insert_season(
        tx,
        Season {
            id: None,
            name: format!("Staffel {}", episode.season),
            season_number: episode.season,
            image: channel.image.clone(),
            series_id,
            source_id: source,
        },
    )?;
    channel.series_id = Some(series_id);
    channel.season_id = Some(season_id);
    channel.episode_num = Some(episode.episode);
    Ok(())
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SeriesCard {
    pub id: i64,
    pub source_id: i64,
    pub name: String,
    pub image: Option<String>,
    pub native: bool,
    pub favorite: bool,
    pub channel: Option<Channel>,
}
#[derive(Debug, Serialize)]
pub struct SeriesSeason {
    pub id: i64,
    pub number: i64,
}
fn offset(page: u32) -> i64 {
    i64::from(page.saturating_sub(1)) * 36
}
pub(crate) fn search(conn: &Connection, filters: Filters) -> Result<Vec<SeriesCard>> {
    if filters.source_ids.is_empty() {
        return Ok(vec![]);
    }
    let query = filters.query.unwrap_or_default();
    let mut terms: Vec<String> = if filters.use_keywords {
        query.split_whitespace().map(|t| format!("%{t}%")).collect()
    } else {
        vec![format!("%{query}%")]
    };
    if terms.is_empty() {
        terms.push("%".into());
    }
    let like = terms
        .iter()
        .map(|_| "name LIKE ?")
        .collect::<Vec<_>>()
        .join(" AND ");
    let ids = vec!["?"; filters.source_ids.len()].join(",");
    let order = match filters.sort {
        crate::sort_type::ALPHABETICAL_DESC => "name DESC",
        crate::sort_type::ALPHABETICAL_ASC => "name ASC",
        _ => "id ASC",
    };
    let favorite = if filters.view_type == crate::view_type::FAVORITES {
        " AND favorite=1"
    } else {
        ""
    };
    let query = format!(
        r#"
    SELECT * FROM (
      SELECT s.id,s.source_id,s.name,s.image,1 AS native,s.favorite FROM m3u_series s
      WHERE s.source_id IN ({ids}) AND EXISTS (
        SELECT 1 FROM channels c WHERE c.source_id=s.source_id AND c.series_id=s.id
        AND c.media_type=2 AND c.hidden=0 AND (? IS NULL OR c.group_id=?))
      UNION ALL
      SELECT id,source_id,name,image,0 AS native,favorite FROM channels
      WHERE source_id IN ({ids}) AND media_type=2 AND series_id IS NULL AND hidden=0
        AND (? IS NULL OR group_id=?)
    ) WHERE {like}{favorite} ORDER BY {order},source_id ASC,native DESC,id ASC LIMIT 36 OFFSET ?
    "#
    );
    let mut values: Vec<rusqlite::types::Value> =
        filters.source_ids.iter().map(|id| (*id).into()).collect();
    let group = filters
        .group_id
        .map_or(rusqlite::types::Value::Null, Into::into);
    values.extend([group.clone(), group.clone()]);
    values.extend(
        filters
            .source_ids
            .iter()
            .map(|id| rusqlite::types::Value::from(*id)),
    );
    values.extend([group.clone(), group]);
    values.extend(terms.into_iter().map(Into::into));
    values.push(offset(filters.page).into());
    let mut cards = conn
        .prepare(&query)?
        .query_map(params_from_iter(values), |r| {
            Ok(SeriesCard {
                id: r.get(0)?,
                source_id: r.get(1)?,
                name: r.get(2)?,
                image: r.get(3)?,
                native: r.get(4)?,
                favorite: r.get(5)?,
                channel: None,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for card in &mut cards {
        if !card.native {
            card.channel = Some(conn.query_row(
                "SELECT * FROM channels WHERE id=? AND source_id=?",
                params![card.id, card.source_id],
                sql::row_to_channel,
            )?);
        }
    }
    Ok(cards)
}
fn series_id(conn: &Connection, card: &SeriesCard) -> Result<i64> {
    if card.native {
        conn.query_row(
            "SELECT id FROM m3u_series WHERE id=? AND source_id=?",
            params![card.id, card.source_id],
            |r| r.get(0),
        )
        .context("Missing series")
    } else {
        let url:String=conn.query_row("SELECT url FROM channels WHERE id=? AND source_id=? AND media_type=2 AND series_id IS NULL",params![card.id,card.source_id],|r|r.get(0))?;
        Ok(url.parse()?)
    }
}
pub(crate) fn seasons(
    conn: &Connection,
    card: &SeriesCard,
    page: u32,
) -> Result<Vec<SeriesSeason>> {
    let series = series_id(conn, card)?;
    Ok(conn.prepare("SELECT id,season_number FROM seasons WHERE source_id=? AND series_id=? ORDER BY season_number ASC,id ASC LIMIT 36 OFFSET ?")?
        .query_map(params![card.source_id,series,offset(page)],|r|Ok(SeriesSeason{id:r.get(0)?,number:r.get(1)?}))?.collect::<rusqlite::Result<Vec<_>>>()?)
}
pub(crate) fn episodes(
    conn: &Connection,
    card: &SeriesCard,
    season: i64,
    page: u32,
) -> Result<Vec<Channel>> {
    let series = series_id(conn, card)?;
    let valid: Option<i64> = conn
        .query_row(
            "SELECT id FROM seasons WHERE id=? AND source_id=? AND series_id=?",
            params![season, card.source_id, series],
            |r| r.get(0),
        )
        .optional()?;
    if valid.is_none() {
        return Ok(vec![]);
    }
    Ok(conn.prepare("SELECT * FROM channels WHERE source_id=? AND series_id=? AND season_id=? AND hidden=0 ORDER BY episode_num ASC,id ASC LIMIT 36 OFFSET ?")?
        .query_map(params![card.source_id,series,season,offset(page)],sql::row_to_channel)?.collect::<rusqlite::Result<Vec<_>>>()?)
}
#[tauri::command]
pub async fn search_series_library(filters: Filters) -> Result<Vec<SeriesCard>, String> {
    tauri::async_runtime::spawn_blocking(move || search(&*sql::get_conn()?, filters))
        .await
        .map_err(|_| "Serien konnten nicht geladen werden".to_owned())?
        .map_err(|_| "Serien konnten nicht geladen werden".to_owned())
}
#[tauri::command]
pub async fn series_seasons(card: SeriesCard, page: u32) -> Result<Vec<SeriesSeason>, String> {
    tauri::async_runtime::spawn_blocking(move || seasons(&*sql::get_conn()?, &card, page))
        .await
        .map_err(|_| "Staffeln konnten nicht geladen werden".to_owned())?
        .map_err(|_| "Staffeln konnten nicht geladen werden".to_owned())
}
#[tauri::command]
pub async fn series_episodes(
    card: SeriesCard,
    season: i64,
    page: u32,
) -> Result<Vec<Channel>, String> {
    tauri::async_runtime::spawn_blocking(move || episodes(&*sql::get_conn()?, &card, season, page))
        .await
        .map_err(|_| "Folgen konnten nicht geladen werden".to_owned())?
        .map_err(|_| "Folgen konnten nicht geladen werden".to_owned())
}

#[tauri::command]
pub async fn set_series_favorite(card: SeriesCard, favorite: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<()> {
        let conn=sql::get_conn()?;
        series_id(&conn,&card)?;
        if card.native {
            conn.execute("UPDATE m3u_series SET favorite=? WHERE id=? AND source_id=?",params![favorite,card.id,card.source_id])?;
        } else {
            conn.execute("UPDATE channels SET favorite=? WHERE id=? AND source_id=? AND media_type=2 AND series_id IS NULL",params![favorite,card.id,card.source_id])?;
        }
        Ok(())
    }).await.map_err(|_|"Serienfavorit konnte nicht gespeichert werden".to_owned())?.map_err(|_|"Serienfavorit konnte nicht gespeichert werden".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_preserves_existing_data_and_is_applied_once() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(r#"
        CREATE TABLE sources(id INTEGER PRIMARY KEY, source_type INTEGER);
        INSERT INTO sources VALUES(1,0),(2,2);
        CREATE TABLE groups(id INTEGER PRIMARY KEY,name TEXT,source_id INTEGER,media_type INTEGER);
        CREATE UNIQUE INDEX index_group_unique ON groups(name,source_id);
        CREATE TABLE channels(id INTEGER PRIMARY KEY,name TEXT,url TEXT,favorite INTEGER,source_id INTEGER,series_id INTEGER,season_id INTEGER,episode_num INTEGER,group_id INTEGER,hidden INTEGER);
        INSERT INTO channels(id,name,url,favorite,source_id) VALUES(1,'Existing movie','https://example.invalid/movie.mp4',1,1);
        "#).unwrap();
        conn.execute_batch(crate::category_selection::SCHEMA)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO source_category_selections VALUES(1,1,'Same',NULL),(2,1,'Other','42');",
        )
        .unwrap();
        let migrations =
            rusqlite_migration::Migrations::new(vec![rusqlite_migration::M::up(SCHEMA)]);
        migrations.to_latest(&mut conn).unwrap();
        migrations.to_latest(&mut conn).unwrap();
        assert_eq!(
            conn.query_row("SELECT favorite FROM channels WHERE id=1", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(crate::category_selection::get(&conn, 1).unwrap().len(), 2);
        assert_eq!(crate::category_selection::get(&conn, 2).unwrap().len(), 1);
        conn.execute(
            "INSERT INTO groups(name,source_id,media_type) VALUES('Same',1,1),('Same',1,2)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO groups(name,source_id) VALUES('Custom',1)", [])
            .unwrap();
        assert!(
            conn.execute("INSERT INTO groups(name,source_id) VALUES('Custom',1)", [])
                .is_err()
        );
    }
    #[test]
    fn offsets_are_safe_for_large_catalogues() {
        assert_eq!(offset(0), 0);
        assert_eq!(offset(1), 0);
        assert_eq!(offset(u32::MAX), 154618822584);
    }
}
