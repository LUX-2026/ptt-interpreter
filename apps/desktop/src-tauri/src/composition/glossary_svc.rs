//! 术语表服务（票 33）：多表实体 + 旧 `hotwords.peer/mine` 兼容。
//!
//! 真值在会话库（`glossary_tables` / `glossary_words`，db v8）。运行时消费者（旁听/发言 actor、
//! 翻译提示词）仍读配置 `hotwords.peer/mine`，所以每次写库后把「当前启用表」的词按方向
//! **镜像**回配置（只写词，不改 `hotwords.enabled/pinyin`）。旧配置在首次访问时包成默认表，
//! 之后配置只是镜像，不再作为术语表的真值。
//!
//! 兼容：`hotwords_set{chain,list}` / `hotword_add{term,side}` 仍可用，分别写入该方向的默认表 /
//! 第一张启用表（没有启用表时同一次操作自动建「我的术语表」，WB-15）。

use ptt_core::{AppError, Config};
use ptt_store::model::{
    GlossaryDirection, GlossaryTable, GlossaryWord, GLOSSARY_NAME_MAX_CHARS, GLOSSARY_TABLES_MAX,
    GLOSSARY_WORDS_PER_TABLE_MAX, GLOSSARY_WORD_MAX_CHARS,
};
use ptt_store::{Store, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use specta::Type;

/// 自动建表名（WB-15）。
pub const AUTO_TABLE_NAME: &str = "我的术语表";

/// 一条术语词（票 21）：词 + 目标译名 + 「常被听成」+ 逐词开关。
/// `target` 空串 = 缺译名（投递阶段判无效，该行不会发送）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GlossaryWordDto {
    pub word: String,
    pub target: String,
    pub misheard: Vec<String>,
    /// 逐词开关（规格字段名 `on`）。
    pub on: bool,
}

impl From<GlossaryWord> for GlossaryWordDto {
    fn from(w: GlossaryWord) -> Self {
        Self {
            word: w.word,
            target: w.target,
            misheard: w.misheard,
            on: w.enabled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GlossaryTableDto {
    pub id: String,
    pub name: String,
    /// `peer` / `mine` / `both`。
    pub direction: String,
    /// 整表开关（规格字段名 `on`）。
    pub on: bool,
    pub words: Vec<GlossaryWordDto>,
}

impl From<GlossaryTable> for GlossaryTableDto {
    fn from(t: GlossaryTable) -> Self {
        Self {
            id: t.id,
            name: t.name,
            direction: t.direction.as_str().to_string(),
            on: t.enabled,
            words: t.words.into_iter().map(Into::into).collect(),
        }
    }
}

fn rejected(detail: &str) -> AppError {
    AppError::internal(format!("rejected:{detail}"))
}

fn map_store(e: StoreError) -> AppError {
    match e {
        StoreError::NotFound(_) => rejected("glossary_not_found"),
        StoreError::Constraint(what) => rejected(what),
        StoreError::DiskFull => {
            AppError::with_detail(ptt_core::ErrorCode::DiskFull, "glossary_write_failed")
        }
        StoreError::Corrupt => rejected("glossary_db_corrupt"),
        StoreError::ReadOnly => rejected("glossary_db_read_only"),
        StoreError::Io(_) => rejected("glossary_write_failed"),
    }
}

pub fn parse_direction(s: &str) -> Result<GlossaryDirection, AppError> {
    GlossaryDirection::parse(s).ok_or_else(|| rejected("glossary_direction"))
}

fn direction_matches(t: &GlossaryTable, dir: GlossaryDirection) -> bool {
    t.direction == dir || t.direction == GlossaryDirection::Both
}

/// 某方向当前启用的词（按表顺序合并、跨表按词去重；含逐词开关状态）。
pub fn active_words(tables: &[GlossaryTable], dir: GlossaryDirection) -> Vec<GlossaryWord> {
    let mut out: Vec<GlossaryWord> = Vec::new();
    for t in tables
        .iter()
        .filter(|t| t.enabled && direction_matches(t, dir))
    {
        for w in &t.words {
            if !out.iter().any(|x| x.word == w.word) {
                out.push(w.clone());
            }
        }
    }
    out
}

/// 旧配置列表里的词（按出现顺序，测试与种子共用词串视图）。
#[cfg(test)]
fn config_words(cfg: &Config, side: &str) -> Vec<String> {
    config_entries(cfg, side)
        .into_iter()
        .map(|w| w.word)
        .collect()
}

/// 旧配置列表里的完整词条（含 target/misheard/on）：首次种子时一并搬进库，避免丢译名。
fn config_entries(cfg: &Config, side: &str) -> Vec<GlossaryWord> {
    cfg.get(&format!("hotwords.{side}"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|h| {
                    let word = h.get("term").and_then(Value::as_str)?.trim();
                    if word.is_empty() {
                        return None;
                    }
                    Some(GlossaryWord {
                        word: word.to_string(),
                        target: h
                            .get("target")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        misheard: h
                            .get("misheard")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default(),
                        enabled: h.get("on").and_then(Value::as_bool).unwrap_or(true),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 首次访问：库内无表时，把旧 `hotwords.peer/mine` 各非空方向包成一张默认表（名「默认（对方说/我说）」，
/// 整表启用）。库内已有表则不动（旧配置此后只是镜像）。返回是否发生了种子。
pub fn ensure_seeded(store: &mut dyn Store, cfg: &Config) -> Result<bool, AppError> {
    if !store.list_glossary_tables().is_empty() {
        return Ok(false);
    }
    let peer = config_entries(cfg, "peer");
    let mine = config_entries(cfg, "mine");
    if peer.is_empty() && mine.is_empty() {
        return Ok(false);
    }
    for (words, dir, name) in [
        (peer, GlossaryDirection::Peer, "默认（对方说）"),
        (mine, GlossaryDirection::Mine, "默认（我说）"),
    ] {
        if words.is_empty() {
            continue;
        }
        let t = store
            .create_glossary_table(name, dir, now_ms())
            .map_err(map_store)?;
        for w in words {
            // 旧配置可能含重复/超长词：能收的收，收不了的跳过（迁移不阻断启动）。
            if store.add_glossary_word(&t.id, &w.word).is_ok() {
                // 连同译名/误听/逐词开关一起搬进库（票 21：库是后续真值）。
                store
                    .set_glossary_word(&t.id, &w.word, &w.target, &w.misheard, w.enabled)
                    .map_err(map_store)?;
            }
        }
    }
    Ok(true)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 把「当前启用表」的词镜像回配置 `hotwords.{peer,mine}`（消费者读这一份）。
/// 词、目标译名、「常被听成」、逐词开关**直接写 store 的真值**（票 21：不再按词从旧配置兜底 target）；
/// 只从配置现有条目按 `term` 保留 `note`/`reading` 等术语表不存的字段。
/// 返回写入后的新配置；值没变也会走一次校验（幂等）。
pub fn mirror(
    store: &dyn Store,
    config: &crate::composition::config_svc::ConfigService,
) -> Result<Config, AppError> {
    let tables = store.list_glossary_tables();
    let current = config.get();
    let existing = |side: &str| -> Vec<Value> {
        current
            .get(&format!("hotwords.{side}"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let peer = merge_words(
        &existing("peer"),
        active_words(&tables, GlossaryDirection::Peer),
    );
    let mine = merge_words(
        &existing("mine"),
        active_words(&tables, GlossaryDirection::Mine),
    );
    config.set_patch(&json!({ "hotwords": { "peer": peer, "mine": mine } }))
}

/// 镜像合并：输出以 store 的词条为准；同一 `term` 复用配置里条目的**其他字段**（note/reading），
/// 但 `target`/`misheard`/`on` 一律由 store 覆盖。
fn merge_words(existing: &[Value], words: Vec<GlossaryWord>) -> Value {
    let arr = words
        .into_iter()
        .map(|w| {
            let mut obj = match existing
                .iter()
                .find(|h| h.get("term").and_then(Value::as_str) == Some(w.word.as_str()))
            {
                Some(old) => old.clone(),
                None => json!({ "term": w.word }),
            };
            if let Some(map) = obj.as_object_mut() {
                map.insert("term".to_string(), json!(w.word));
                map.insert("target".to_string(), json!(w.target));
                map.insert("misheard".to_string(), json!(w.misheard));
                map.insert("on".to_string(), json!(w.enabled));
            }
            obj
        })
        .collect();
    Value::Array(arr)
}

pub fn list(
    store: &mut dyn Store,
    config: &crate::composition::config_svc::ConfigService,
) -> Result<Vec<GlossaryTableDto>, AppError> {
    ensure_seeded(store, &config.get())?;
    Ok(store
        .list_glossary_tables()
        .into_iter()
        .map(Into::into)
        .collect())
}

fn check_name(name: &str) -> Result<(), AppError> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > GLOSSARY_NAME_MAX_CHARS {
        return Err(rejected("glossary_name"));
    }
    Ok(())
}

fn check_word(word: &str) -> Result<(), AppError> {
    let w = word.trim();
    if w.is_empty() || w.chars().count() > GLOSSARY_WORD_MAX_CHARS {
        return Err(rejected("glossary_word"));
    }
    Ok(())
}

pub fn create(
    store: &mut dyn Store,
    name: &str,
    direction: Option<&str>,
) -> Result<GlossaryTableDto, AppError> {
    check_name(name)?;
    let dir = match direction {
        Some(d) => parse_direction(d)?,
        // 界面总从某一栏新建；缺省按「两边」，不猜某一方向。
        None => GlossaryDirection::Both,
    };
    if store.list_glossary_tables().len() >= GLOSSARY_TABLES_MAX {
        return Err(rejected("glossary_tables_full"));
    }
    store
        .create_glossary_table(name.trim(), dir, now_ms())
        .map(Into::into)
        .map_err(map_store)
}

pub fn rename(store: &mut dyn Store, id: &str, name: &str) -> Result<GlossaryTableDto, AppError> {
    check_name(name)?;
    store
        .rename_glossary_table(id, name.trim())
        .map(Into::into)
        .map_err(map_store)
}

pub fn set_enabled(
    store: &mut dyn Store,
    id: &str,
    on: bool,
) -> Result<GlossaryTableDto, AppError> {
    store
        .set_glossary_enabled(id, on)
        .map(Into::into)
        .map_err(map_store)
}

pub fn add_word(store: &mut dyn Store, id: &str, word: &str) -> Result<GlossaryTableDto, AppError> {
    check_word(word)?;
    store
        .add_glossary_word(id, word.trim())
        .map(Into::into)
        .map_err(map_store)
}

/// 原地改词（N-1108）：满额表编辑也走这里，不再“先加新词后删旧词”而撞上限。
pub fn update_word(
    store: &mut dyn Store,
    id: &str,
    old_word: &str,
    new_word: &str,
) -> Result<GlossaryTableDto, AppError> {
    check_word(new_word)?;
    store
        .update_glossary_word(id, old_word.trim(), new_word.trim())
        .map(Into::into)
        .map_err(map_store)
}

/// 写该词的目标译名 / 「常被听成」/ 逐词开关（票 21）；不增删词条。
pub fn set_word(
    store: &mut dyn Store,
    id: &str,
    word: &str,
    target: &str,
    misheard: &[String],
    enabled: bool,
) -> Result<GlossaryTableDto, AppError> {
    store
        .set_glossary_word(id, word.trim(), target, misheard, enabled)
        .map(Into::into)
        .map_err(map_store)
}

pub fn remove_word(
    store: &mut dyn Store,
    id: &str,
    word: &str,
) -> Result<GlossaryTableDto, AppError> {
    store
        .remove_glossary_word(id, word.trim())
        .map(Into::into)
        .map_err(map_store)
}

pub fn delete(store: &mut dyn Store, id: &str) -> Result<(), AppError> {
    store.delete_glossary_table(id).map_err(map_store)
}

/// 该方向的默认表：优先名字以「默认」开头的表，否则第一张同方向表；都没有则 `None`。
fn default_table_id(store: &dyn Store, dir: GlossaryDirection) -> Option<String> {
    let tables = store.list_glossary_tables();
    tables
        .iter()
        .find(|t| t.direction == dir && t.name.starts_with("默认"))
        .or_else(|| tables.iter().find(|t| t.direction == dir))
        .map(|t| t.id.clone())
}

/// 该方向第一张启用表（含 `both`）。
fn active_table_id(store: &dyn Store, dir: GlossaryDirection) -> Option<String> {
    store
        .list_glossary_tables()
        .into_iter()
        .find(|t| t.enabled && direction_matches(t, dir))
        .map(|t| t.id)
}

/// 自动建「我的术语表」（重名时加序号；≤20 字）。
fn auto_create(store: &mut dyn Store, dir: GlossaryDirection) -> Result<String, AppError> {
    let names: Vec<String> = store
        .list_glossary_tables()
        .into_iter()
        .map(|t| t.name)
        .collect();
    let mut name = AUTO_TABLE_NAME.to_string();
    let mut n = 2;
    while names.iter().any(|x| x == &name) {
        name = format!("{AUTO_TABLE_NAME} {n}");
        n += 1;
    }
    let t = store
        .create_glossary_table(&name, dir, now_ms())
        .map_err(map_store)?;
    Ok(t.id)
}

/// 兼容 `hotword_add`：加入该方向第一张启用表；没有启用表时自动建「我的术语表」并加入。
pub fn compat_hotword_add(
    store: &mut dyn Store,
    cfg: &Config,
    dir: GlossaryDirection,
    term: &str,
) -> Result<(), AppError> {
    ensure_seeded(store, cfg)?;
    check_word(term)?;
    let id = match active_table_id(store, dir) {
        Some(id) => id,
        None => auto_create(store, dir)?,
    };
    add_word(store, &id, term)?;
    Ok(())
}

/// 兼容 `hotwords_set`：整体替换该方向默认表的词。
pub fn compat_hotwords_set(
    store: &mut dyn Store,
    cfg: &Config,
    dir: GlossaryDirection,
    list: &[String],
) -> Result<(), AppError> {
    ensure_seeded(store, cfg)?;
    // 先整表校验再动库：超过 200 条直接拒绝，避免“删了旧词、加了一半”的部分写入。
    let mut unique: Vec<String> = Vec::new();
    for w in list {
        check_word(w)?;
        let w = w.trim();
        if !unique.iter().any(|x| x == w) {
            unique.push(w.to_string());
        }
    }
    if unique.len() > GLOSSARY_WORDS_PER_TABLE_MAX {
        return Err(rejected("glossary_full"));
    }
    let id = match default_table_id(store, dir) {
        Some(id) => id,
        None => auto_create(store, dir)?,
    };
    let current = store.get_glossary_table(&id).map_err(map_store)?;
    for w in &current.words {
        store
            .remove_glossary_word(&id, &w.word)
            .map_err(map_store)?;
    }
    for w in &unique {
        store.add_glossary_word(&id, w).map_err(map_store)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::Services;

    fn words(cfg: &Config, side: &str) -> Vec<String> {
        config_words(cfg, side)
    }

    fn texts(words: &[crate::composition::glossary_svc::GlossaryWordDto]) -> Vec<String> {
        words.iter().map(|w| w.word.clone()).collect()
    }

    #[test]
    fn legacy_hotwords_become_default_tables_and_stay_readable() {
        let svc = Services::in_memory();
        svc.config
            .set_patch(&json!({"hotwords":{"peer":[{"term":"Zephyr"}],"mine":[{"term":"同传箱"}]}}))
            .unwrap();
        let mut store = svc.store.lock().unwrap();
        let tables = list(&mut **store, &svc.config).unwrap();
        assert_eq!(tables.len(), 2, "两个方向各一张默认表");
        let peer = tables.iter().find(|t| t.direction == "peer").unwrap();
        assert_eq!((peer.name.as_str(), peer.on), ("默认（对方说）", true));
        assert_eq!(texts(&peer.words), vec!["Zephyr".to_string()]);
        let mine = tables.iter().find(|t| t.direction == "mine").unwrap();
        assert_eq!(texts(&mine.words), vec!["同传箱".to_string()]);
        // 再次读取不重复建表（幂等）
        assert_eq!(list(&mut **store, &svc.config).unwrap().len(), 2);
    }

    #[test]
    fn compat_hotword_add_writes_active_table_and_autocreates() {
        let svc = Services::in_memory();
        let mut store = svc.store.lock().unwrap();
        compat_hotword_add(
            &mut **store,
            &svc.config.get(),
            GlossaryDirection::Peer,
            " Zephyr ",
        )
        .unwrap();
        compat_hotword_add(
            &mut **store,
            &svc.config.get(),
            GlossaryDirection::Peer,
            "Zephyr",
        )
        .unwrap();
        let tables = list(&mut **store, &svc.config).unwrap();
        assert_eq!(tables.len(), 1, "无表时自动建一张");
        assert_eq!(tables[0].name, AUTO_TABLE_NAME);
        assert_eq!(
            texts(&tables[0].words),
            vec!["Zephyr".to_string()],
            "同表同词幂等"
        );
        compat_hotword_add(
            &mut **store,
            &svc.config.get(),
            GlossaryDirection::Mine,
            "同传箱",
        )
        .unwrap();
        let tables = list(&mut **store, &svc.config).unwrap();
        assert_eq!(tables.len(), 2);
        let mine = tables.iter().find(|t| t.direction == "mine").unwrap();
        assert_eq!(
            texts(&mine.words),
            vec!["同传箱".to_string()],
            "两方向互不混"
        );
        assert!(tables
            .iter()
            .find(|t| t.direction == "peer")
            .unwrap()
            .words
            .iter()
            .all(|w| w.word != "同传箱"));
    }

    #[test]
    fn mirror_preserves_existing_target_note_and_misheard_for_same_term() {
        // 票 21：首次种子把旧配置的 target/misheard/on 搬进库；镜像再从库写回，note 仍按词保留。
        let svc = Services::in_memory();
        svc.config
            .set_patch(&json!({"hotwords":{"peer":[
                {"term":"网关","target":"gateway","note":"网络设备","misheard":["网贯"]}
            ]}}))
            .unwrap();
        let mut store = svc.store.lock().unwrap();
        ensure_seeded(&mut **store, &svc.config.get()).unwrap();
        let cfg = mirror(&**store, &svc.config).unwrap();
        let peer = cfg.get("hotwords.peer").and_then(Value::as_array).unwrap();
        let h = peer
            .iter()
            .find(|x| x.get("term").and_then(Value::as_str) == Some("网关"))
            .expect("镜像后词仍在");
        assert_eq!(h.get("target").and_then(Value::as_str), Some("gateway"));
        assert_eq!(h.get("note").and_then(Value::as_str), Some("网络设备"));
        assert_eq!(
            h.get("misheard").and_then(Value::as_array).map(|a| a.len()),
            Some(1),
            "「常被听成」不能丢"
        );
        // 新增词仍带默认 on，不报错。
        let t = create(&mut **store, "新增", Some("peer")).unwrap();
        add_word(&mut **store, &t.id, "新词").unwrap();
        let cfg = mirror(&**store, &svc.config).unwrap();
        assert_eq!(words(&cfg, "peer").last().map(String::as_str), Some("新词"));
        let peer = cfg.get("hotwords.peer").and_then(Value::as_array).unwrap();
        let added = peer
            .iter()
            .find(|x| x.get("term").and_then(Value::as_str) == Some("新词"))
            .unwrap();
        assert_eq!(added.get("on").and_then(Value::as_bool), Some(true));
    }

    #[test]
    fn mirror_only_copies_enabled_tables_of_matching_direction() {
        let svc = Services::in_memory();
        let mut store = svc.store.lock().unwrap();
        let a = create(&mut **store, "产品术语", Some("peer")).unwrap();
        let b = create(&mut **store, "人名", Some("mine")).unwrap();
        let c = create(&mut **store, "两边", Some("both")).unwrap();
        add_word(&mut **store, &a.id, "Zephyr").unwrap();
        add_word(&mut **store, &b.id, "章总").unwrap();
        add_word(&mut **store, &c.id, "同传箱").unwrap();
        set_enabled(&mut **store, &b.id, false).unwrap();
        let cfg = mirror(&**store, &svc.config).unwrap();
        assert_eq!(
            words(&cfg, "peer"),
            vec!["Zephyr".to_string(), "同传箱".to_string()]
        );
        assert_eq!(
            words(&cfg, "mine"),
            vec!["同传箱".to_string()],
            "停用的表不生效"
        );
        // 重新启用后镜像更新
        set_enabled(&mut **store, &b.id, true).unwrap();
        let cfg = mirror(&**store, &svc.config).unwrap();
        assert_eq!(
            words(&cfg, "mine"),
            vec!["章总".to_string(), "同传箱".to_string()]
        );
        // 多表可同时启用
        assert!(
            list(&mut **store, &svc.config)
                .unwrap()
                .iter()
                .filter(|t| t.direction != "mine" || t.on)
                .count()
                >= 2
        );
    }

    #[test]
    fn create_defaults_active_and_validates_names_and_directions() {
        let svc = Services::in_memory();
        let mut store = svc.store.lock().unwrap();
        let t = create(&mut **store, " 产品术语 ", Some("peer")).unwrap();
        assert!(t.on, "新建默认激活");
        assert_eq!(t.name, "产品术语");
        assert!(create(&mut **store, "产品术语", Some("mine")).is_err());
        assert_eq!(
            create(&mut **store, "", Some("peer"))
                .unwrap_err()
                .detail
                .as_deref(),
            Some("rejected:glossary_name")
        );
        assert_eq!(
            create(&mut **store, "x", Some("sideways"))
                .unwrap_err()
                .detail
                .as_deref(),
            Some("rejected:glossary_direction")
        );
        assert_eq!(
            add_word(&mut **store, &t.id, &"长".repeat(41))
                .unwrap_err()
                .detail
                .as_deref(),
            Some("rejected:glossary_word")
        );
        assert_eq!(
            add_word(&mut **store, "missing", "x")
                .unwrap_err()
                .detail
                .as_deref(),
            Some("rejected:glossary_not_found")
        );
    }

    #[test]
    fn delete_last_table_is_rejected_and_history_survives() {
        let svc = Services::in_memory();
        let mut store = svc.store.lock().unwrap();
        let a = create(&mut **store, "一", Some("peer")).unwrap();
        let b = create(&mut **store, "二", Some("peer")).unwrap();
        delete(&mut **store, &a.id).unwrap();
        assert_eq!(
            delete(&mut **store, &b.id).unwrap_err().detail.as_deref(),
            Some("rejected:glossary_last_table")
        );
        assert_eq!(store.list_glossary_tables().len(), 1);
    }

    #[test]
    fn add_word_rejects_201_without_partial_write_and_other_tables_stay_usable() {
        let svc = Services::in_memory();
        let mut store = svc.store.lock().unwrap();
        let full = create(&mut **store, "满表", Some("peer")).unwrap();
        for i in 0..GLOSSARY_WORDS_PER_TABLE_MAX {
            add_word(&mut **store, &full.id, &format!("词{i}")).unwrap();
        }
        let err = add_word(&mut **store, &full.id, "第201个").unwrap_err();
        assert_eq!(err.detail.as_deref(), Some("rejected:glossary_full"));
        let t = store.get_glossary_table(&full.id).unwrap();
        assert_eq!(t.words.len(), GLOSSARY_WORDS_PER_TABLE_MAX);
        assert!(
            !t.words.iter().any(|w| w.word == "第201个"),
            "拒绝后不部分写入"
        );
        // 同词幂等，不占额外额度
        let t = add_word(&mut **store, &full.id, "词0").unwrap();
        assert_eq!(t.words.len(), GLOSSARY_WORDS_PER_TABLE_MAX);
        // 其他表不受影响
        let other = create(&mut **store, "另一张", Some("mine")).unwrap();
        let t = add_word(&mut **store, &other.id, "另一个词").unwrap();
        assert_eq!(texts(&t.words), vec!["另一个词".to_string()]);
        // 删一个后可立即再加
        remove_word(&mut **store, &full.id, "词0").unwrap();
        let t = add_word(&mut **store, &full.id, "第201个").unwrap();
        assert_eq!(t.words.len(), GLOSSARY_WORDS_PER_TABLE_MAX);
        assert_eq!(t.words.last().map(|w| w.word.as_str()), Some("第201个"));
    }

    #[test]
    fn compat_hotwords_set_rejects_201_without_partial_write() {
        let svc = Services::in_memory();
        let mut store = svc.store.lock().unwrap();
        compat_hotwords_set(
            &mut **store,
            &svc.config.get(),
            GlossaryDirection::Peer,
            &["旧词".to_string()],
        )
        .unwrap();
        let list: Vec<String> = (0..=GLOSSARY_WORDS_PER_TABLE_MAX)
            .map(|i| format!("批量词{i}"))
            .collect();
        let err = compat_hotwords_set(
            &mut **store,
            &svc.config.get(),
            GlossaryDirection::Peer,
            &list,
        )
        .unwrap_err();
        assert_eq!(err.detail.as_deref(), Some("rejected:glossary_full"));
        let tables = store.list_glossary_tables();
        let peer = tables
            .iter()
            .find(|t| t.direction == GlossaryDirection::Peer)
            .unwrap();
        assert_eq!(
            peer.words
                .iter()
                .map(|w| w.word.clone())
                .collect::<Vec<_>>(),
            vec!["旧词".to_string()],
            "拒绝时保留原表，不部分替换"
        );
    }

    #[test]
    fn mirror_writes_store_target_and_ignores_old_config_target() {
        // 票 21：target/misheard 以库为真值，镜像不再按词从旧配置兜底。
        let svc = Services::in_memory();
        svc.config
            .set_patch(&json!({"hotwords":{"peer":[{"term":"网关","target":"old-gateway"}]}}))
            .unwrap();
        let mut store = svc.store.lock().unwrap();
        ensure_seeded(&mut **store, &svc.config.get()).unwrap();
        let t = store.list_glossary_tables()[0].clone();

        set_word(
            &mut **store,
            &t.id,
            "网关",
            "gateway",
            &["网贯".into()],
            true,
        )
        .unwrap();
        let cfg = mirror(&**store, &svc.config).unwrap();
        let peer = cfg.get("hotwords.peer").and_then(Value::as_array).unwrap();
        assert_eq!(
            peer[0].get("target").and_then(Value::as_str),
            Some("gateway"),
            "库里的 new target 覆盖旧配置"
        );
        assert_eq!(
            peer[0].get("misheard").and_then(Value::as_array).cloned(),
            Some(vec![json!("网贯")])
        );

        // 用户清空译名 = 该行不再发送；不能把旧配置的 target 复活。
        set_word(&mut **store, &t.id, "网关", "", &[], true).unwrap();
        let cfg = mirror(&**store, &svc.config).unwrap();
        let peer = cfg.get("hotwords.peer").and_then(Value::as_array).unwrap();
        assert_eq!(
            peer[0].get("target").and_then(Value::as_str),
            Some(""),
            "空译名必须如实写空，不依赖旧配置兜底"
        );
    }

    /// 从镜像配置重建云端腿的投递输入（与前端 `combinedGlossary`/`glossaryFromConfig` 同构）。
    fn link_glossary(cfg: &Config, side: &str) -> ptt_link::glossary::Glossary {
        let arr = cfg
            .get(&format!("hotwords.{side}"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let entries = arr
            .iter()
            .filter(|h| h.get("on").and_then(Value::as_bool) != Some(false))
            .filter_map(|h| {
                Some(ptt_link::glossary::GlossaryEntry {
                    written: h.get("term").and_then(Value::as_str)?.trim().to_string(),
                    translation: h
                        .get("target")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    misheard: h
                        .get("misheard")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                })
            })
            .filter(|e| !e.written.is_empty() || !e.translation.is_empty())
            .collect();
        ptt_link::glossary::Glossary {
            entries,
            background: None,
        }
    }

    #[test]
    fn word_with_target_reaches_cloud_projection_end_to_end() {
        // 接线四环断言（票 21）：真实写词+译名（经 svc，即 IPC 命令层，不直调 store 的业务判断）
        // → store → mirror → hotwords.* → crates/link::project：预览 200 内且 ignored=0。
        let svc = Services::in_memory();
        let mut store = svc.store.lock().unwrap();
        let t = create(&mut **store, "产品术语", Some("peer")).unwrap();
        add_word(&mut **store, &t.id, "Zephyr").unwrap();
        set_word(
            &mut **store,
            &t.id,
            "Zephyr",
            "微风",
            &["Zefir".into()],
            true,
        )
        .unwrap();
        let cfg = mirror(&**store, &svc.config).unwrap();

        let projected = ptt_link::glossary::project(
            &link_glossary(&cfg, "peer"),
            ptt_link::glossary::GlossaryCaps::GEMINI_LIVE,
        );
        assert_eq!(projected.ignored, 0, "有译名的词一条都不该被忽略");
        assert_eq!(projected.glossary.entries.len(), 1);
        assert_eq!(projected.glossary.entries[0].translation, "微风");
        assert_eq!(
            projected.glossary.entries[0].misheard,
            vec!["Zefir".to_string()]
        );

        // 逐词关掉后：镜像写 on=false，投递输入里不再出现该词（不计 ignored）。
        set_word(
            &mut **store,
            &t.id,
            "Zephyr",
            "微风",
            &["Zefir".into()],
            false,
        )
        .unwrap();
        let cfg = mirror(&**store, &svc.config).unwrap();
        let projected = ptt_link::glossary::project(
            &link_glossary(&cfg, "peer"),
            ptt_link::glossary::GlossaryCaps::GEMINI_LIVE,
        );
        assert!(projected.glossary.entries.is_empty(), "关闭的词不投递");
        assert_eq!(projected.ignored, 0);
    }

    #[test]
    fn direction_total_can_exceed_200_when_split_across_tables() {
        let svc = Services::in_memory();
        let mut store = svc.store.lock().unwrap();
        let a = create(&mut **store, "甲表", Some("peer")).unwrap();
        let b = create(&mut **store, "乙表", Some("peer")).unwrap();
        for i in 0..110 {
            add_word(&mut **store, &a.id, &format!("甲{i}")).unwrap();
            add_word(&mut **store, &b.id, &format!("乙{i}")).unwrap();
        }
        let cfg = mirror(&**store, &svc.config).unwrap();
        assert_eq!(
            words(&cfg, "peer").len(),
            220,
            "方向合计不设第二套上限（每表各自 ≤200）"
        );
    }
}
