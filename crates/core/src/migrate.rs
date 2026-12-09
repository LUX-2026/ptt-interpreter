//! 配置迁移（spec/migrations.md）：纯函数，逐版本 `N → N+1`，幂等；备份/落盘由调用方（store）负责。

use serde_json::{json, Map, Value};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MigrateError {
    #[error("config root is not an object")]
    NotObject,
    #[error("no migration step from v{0}")]
    UnknownVersion(u32),
}

const KINDS: &[&str] = &[
    "openai_compat",
    "anthropic",
    "gemini",
    "deepseek",
    "bigmodel",
    "aliyun",
    "cohere",
    "ollama",
    "lmstudio",
];

/// 把版本 `from` 的配置迁移到当前版本。
pub fn migrate_config(mut v: Value, from: u32) -> Result<Value, MigrateError> {
    let mut ver = from;
    while ver < crate::config::SCHEMA_VERSION {
        v = match ver {
            1 => migrate_v1_to_v2(v)?,
            2 => migrate_v2_to_v3(v)?,
            3 => migrate_v3_to_v4(v)?,
            4 => migrate_v4_to_v5(v)?,
            5 => migrate_v5_to_v6(v)?,
            6 => migrate_v6_to_v7(v)?,
            n => return Err(MigrateError::UnknownVersion(n)),
        };
        ver += 1;
    }
    Ok(v)
}

/// 清除遗留的 `llm.backends.*.api_key_ref`（钥匙串方案已取消，旧字段只读不用，不崩），
/// 以及已删除功能留下的键：`subtitle` 下的 `ball` 整段、`hotkeys.toggle_ball`（悬浮球 2026-11-11 裁定砍掉）、
/// `translate.auto_terms`（2026-11-25 死控件清理：无后端读者与自动抽术语实现）、
/// `voice.listen_speed` 与 `perf.asr_tier`（2026-11-25 票 04 死控件清理：前者全仓无读者，后者运行时无档位切换能力；
/// 旧值读取不报错，直接丢弃；`tier_defaults.<A|B|C>.asr_tier` 一并丢弃，否则「恢复推荐」会把已删键写回 `perf`）。
/// 在版本判断之前对所有配置运行，因此已是当前版本的文件也能被清理；配置校验入口也会调用；对任意版本幂等；返回是否有改动。
pub fn strip_legacy_key_refs(v: &mut Value) -> bool {
    let mut changed = false;
    if let Some(be) = v
        .pointer_mut("/llm/backends")
        .and_then(Value::as_object_mut)
    {
        for b in be.values_mut() {
            if let Some(o) = b.as_object_mut() {
                changed |= o.remove("api_key_ref").is_some();
            }
        }
    }
    if let Some(sub) = v.get_mut("subtitle").and_then(Value::as_object_mut) {
        changed |= sub.remove("ball").is_some();
    }
    if let Some(hk) = v.get_mut("hotkeys").and_then(Value::as_object_mut) {
        changed |= hk.remove("toggle_ball").is_some();
    }
    if let Some(tr) = v.get_mut("translate").and_then(Value::as_object_mut) {
        changed |= tr.remove("auto_terms").is_some();
    }
    if let Some(voice) = v.get_mut("voice").and_then(Value::as_object_mut) {
        changed |= voice.remove("listen_speed").is_some();
    }
    if let Some(perf) = v.get_mut("perf").and_then(Value::as_object_mut) {
        changed |= perf.remove("asr_tier").is_some();
    }
    if let Some(tiers) = v.get_mut("tier_defaults").and_then(Value::as_object_mut) {
        for t in ["A", "B", "C"] {
            if let Some(o) = tiers.get_mut(t).and_then(Value::as_object_mut) {
                changed |= o.remove("asr_tier").is_some();
            }
        }
    }
    // 2026-11-28（票 v2-dual-fix/05）：云端死配置从 schema 撤回，已落盘配置读时剔除，
    // 否则 `additionalProperties:false` 会判整份配置损坏。keepalive_ms 保留并已接上心跳周期。
    if let Some(cloud) = v.pointer_mut("/link/cloud").and_then(Value::as_object_mut) {
        changed |= cloud.remove("idle_ms").is_some();
        changed |= cloud.remove("max_reconnects").is_some();
    }
    changed
}

/// N-1126 出声来源迁移（与 schema 版本无关、对任意版本幂等）：配置里**没有** `voice.engine` 键时：
/// - `speak.voice == "fixed"`（旧版的唯一意图）→ 视为老用户显式选过 Kokoro：
///   写入 `voice.engine="kokoro"`，并把旧口径解析出的 Kokoro 音色固化到
///   `voice.zh_kokoro_voice` / `voice.en_kokoro_voice`（`voice.fixed_voice` 是有效数字 0–102 → 原样；
///   否则 zh 25、en 0），升级前后听感不变；
/// - 其它旧配置 → `voice.engine="auto"`（新装默认 auto）。
///
/// 已有 `voice.engine` 的配置不动。返回是否有改动。
pub fn apply_voice_engine_migration(v: &mut Value) -> bool {
    if v.pointer("/voice/engine").is_some() {
        return false;
    }
    let old_fixed = v
        .pointer("/speak/voice")
        .and_then(Value::as_str)
        .is_some_and(|s| s == "fixed");
    let engine = if old_fixed { "kokoro" } else { "auto" };
    let mut changed = set_pointer(v, "/voice/engine", json!(engine));
    if old_fixed {
        let frozen = v
            .pointer("/voice/fixed_voice")
            .and_then(Value::as_str)
            .and_then(|s| s.trim().parse::<i32>().ok())
            .and_then(|n| u8::try_from(n).ok())
            .filter(|id| *id < 103);
        let (zh, en) = frozen.map_or((25u8, 0u8), |id| (id, id));
        if v.pointer("/voice/zh_kokoro_voice").is_none() {
            changed |= set_pointer(v, "/voice/zh_kokoro_voice", json!(zh.to_string()));
        }
        if v.pointer("/voice/en_kokoro_voice").is_none() {
            changed |= set_pointer(v, "/voice/en_kokoro_voice", json!(en.to_string()));
        }
    }
    changed
}

/// 「说话并入字幕」（2026-11-25）：旧 `listen.output` 三态 → `listen.voice` 布尔。
///
/// `listen.output` 已从 schema 删除；读到即映射并移除（与 schema 版本无关、对任意版本幂等）：
/// - `listen.enabled=false`（旧默认）→ 旧三态从未生效，不打开任何消费者（保持「什么都没发生」）；
/// - `listen.enabled=true` + `subtitle` → 翻译字幕开、听译文关；
/// - `listen.enabled=true` + `both` → 翻译字幕开、听译文开；
/// - `listen.enabled=true` + `voice`（**仅朗读，已废止**）→ 两开：新规格不允许「只念不看」，
///   升级后至少保持「能听」；映射理由与留痕见 `spec/migrations.md` §3。
///
/// 已有 `listen.voice` 的配置不覆盖（只删 output）。返回是否有改动。
pub fn apply_listen_consumer_migration(v: &mut Value) -> bool {
    let Some(listen) = v.get_mut("listen").and_then(Value::as_object_mut) else {
        return false;
    };
    let Some(output) = listen.remove("output") else {
        return false;
    };
    let was_on = listen
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let output = output.as_str().unwrap_or("subtitle");
    if was_on && matches!(output, "both" | "voice") && listen.get("voice").is_none() {
        listen.insert("voice".into(), json!(true));
    }
    true
}

/// 2026-11-25「字幕窗彻底移除点击穿透」：旧 `subtitle.click_through` 档位（off/statusbar_only/full）
/// 已从 schema 删除；读到即移除（与 schema 版本无关、对任意版本幂等）。旧值一律按「不穿透」运行，
/// 不再有「点上去落到会议软件」的档位。返回是否有改动。
pub fn apply_click_through_removal(v: &mut Value) -> bool {
    v.get_mut("subtitle")
        .and_then(Value::as_object_mut)
        .and_then(|sub| sub.remove("click_through"))
        .is_some()
}

/// 2026-12-08（SPEC-MT-02）：`hotkeys.discard` 全仓无读者（确认面板「放弃」走
/// `hotkeys.confirm_discard`，Esc 在窗内硬编码），从 schema 删除；读到即移除，否则
/// `hotkeys.additionalProperties:false` 会把旧配置判成损坏。旧值不迁移、界面无变化。返回是否有改动。
pub fn apply_hotkeys_discard_removal(v: &mut Value) -> bool {
    v.get_mut("hotkeys")
        .and_then(Value::as_object_mut)
        .and_then(|h| h.remove("discard"))
        .is_some()
}

/// 旧/重复键别名（权威为 `llm.*`，冲突时 llm 优先）：仅当用户配置里**没有**目标键时，才把别名键的值拷过去。
/// 必须在 `fill_defaults` 之前调用（补齐后目标键恒存在）。多个别名指向同一目标时按表序取第一个存在者。
/// 返回是否有改动。见 spec/config.schema.json 的 translate.timeout_s / listen|speak.context_turns 描述与 ADR-0012。
pub fn apply_key_aliases(v: &mut Value) -> bool {
    const ALIASES: &[(&str, &str)] = &[
        ("/translate/timeout_s", "/llm/tasks/translate/timeout_s"),
        ("/listen/context_turns", "/llm/tasks/translate/ctx_turns"),
        ("/speak/context_turns", "/llm/tasks/translate/ctx_turns"),
    ];
    let mut changed = false;
    for (alias, target) in ALIASES {
        if v.pointer(target).is_some() {
            continue;
        }
        let Some(val) = v.pointer(alias).cloned() else {
            continue;
        };
        if set_pointer(v, target, val) {
            changed = true;
        }
    }
    changed
}

fn set_pointer(root: &mut Value, ptr: &str, val: Value) -> bool {
    let mut cur = root;
    let mut parts = ptr.split('/').skip(1).peekable();
    while let Some(k) = parts.next() {
        let Some(obj) = cur.as_object_mut() else {
            return false;
        };
        if parts.peek().is_none() {
            obj.insert(k.to_string(), val);
            return true;
        }
        cur = obj
            .entry(k.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    false
}

fn str_nonempty(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// v1 → v2：任务级 LLM 路由（ADR-0007）。
///
/// - `translate.{provider,base_url,model}` → `llm.backends.default`（旧 `api_key_ref` 丢弃，`api_key` 留空待用户填写），`llm.tasks.translate.primary="default"`；
/// - `translate.fallback` 非空 → `llm.backends.fallback` 且 `llm.tasks.translate.fallback="fallback"`
///   （对象形态按同名字段读取；字符串形态视为备用模型名，其余沿用主后端）；
/// - `subtitle.click_through` bool → `"full"`/`"statusbar_only"`；
/// - `speak.max_record_s` 保留（仅在越出 schema 的 10–120 时夹取）；`subtitle.max_lines` 夹取到 2–4。
pub fn migrate_v1_to_v2(mut v: Value) -> Result<Value, MigrateError> {
    let root = v.as_object_mut().ok_or(MigrateError::NotObject)?;

    // translate → llm
    if let Some(tr) = root.get_mut("translate").and_then(Value::as_object_mut) {
        let provider = tr.remove("provider");
        let base_url = tr.remove("base_url");
        let model = tr.remove("model");
        // 旧 api_key_ref 仅是钥匙串引用，不含密钥；方案取消后直接丢弃，用户在设置页重填 api_key。
        let key_ref = tr.remove("api_key_ref");
        let fallback = tr.remove("fallback");

        let kind_of = |p: Option<&Value>| -> String {
            match str_nonempty(p) {
                Some(k) if KINDS.contains(&k) => k.to_string(),
                _ => "openai_compat".to_string(),
            }
        };
        let has_main = [&provider, &base_url, &model, &key_ref]
            .iter()
            .any(|x| str_nonempty(x.as_ref()).is_some());
        let mut backends = Map::new();
        let main_obj = json!({
            "kind": kind_of(provider.as_ref()),
            "base_url": str_nonempty(base_url.as_ref()).unwrap_or(""),
            "model": str_nonempty(model.as_ref()).unwrap_or(""),
            "api_key": "",
        });
        if has_main {
            backends.insert("default".into(), main_obj.clone());
        }
        let mut fallback_name = None;
        let fb_obj = match &fallback {
            Some(Value::String(s)) if !s.is_empty() => {
                let mut o = main_obj.clone();
                o["model"] = json!(s);
                Some(o)
            }
            Some(Value::Object(o)) if !o.is_empty() => Some(json!({
                "kind": kind_of(o.get("provider").or_else(|| o.get("kind"))),
                "base_url": str_nonempty(o.get("base_url")).unwrap_or(""),
                "model": str_nonempty(o.get("model")).unwrap_or(""),
                "api_key": "",
            })),
            _ => None,
        };
        if let Some(o) = fb_obj {
            backends.insert("fallback".into(), o);
            fallback_name = Some("fallback");
        }
        if !backends.is_empty() {
            let llm = root.entry("llm").or_insert_with(|| json!({}));
            if let Some(llm) = llm.as_object_mut() {
                let be = llm.entry("backends").or_insert_with(|| json!({}));
                if let Some(be) = be.as_object_mut() {
                    for (k, val) in backends {
                        be.entry(k).or_insert(val);
                    }
                }
                let tasks = llm.entry("tasks").or_insert_with(|| json!({}));
                if let Some(t) = tasks.as_object_mut() {
                    let tt = t.entry("translate").or_insert_with(|| json!({}));
                    if let Some(tt) = tt.as_object_mut() {
                        if has_main {
                            tt.entry("primary").or_insert(json!("default"));
                        }
                        if let Some(n) = fallback_name {
                            tt.entry("fallback").or_insert(json!(n));
                        }
                    }
                }
            }
        }
    }

    // subtitle
    if let Some(sub) = root.get_mut("subtitle").and_then(Value::as_object_mut) {
        // 2026-11-25：点击穿透已彻底移除；旧布尔档位直接丢弃，不再迁移成 enum。
        sub.remove("click_through");
        if let Some(n) = sub.get("max_lines").and_then(Value::as_i64) {
            sub.insert("max_lines".into(), json!(n.clamp(2, 4)));
        }
    }
    // speak.max_record_s：>40 保留；仅夹到 schema 范围
    if let Some(sp) = root.get_mut("speak").and_then(Value::as_object_mut) {
        if let Some(n) = sp.get("max_record_s").and_then(Value::as_i64) {
            sp.insert("max_record_s".into(), json!(n.clamp(10, 120)));
        }
    }
    root.insert("schema_version".into(), json!(2));
    Ok(v)
}

/// v2 → v3（V2-1A，07 §C-21，D50/D58⑩）：加载期缺键迁移，**保持升级用户的有效行为不变**。
///
/// - 缺 `speak.mode` → 按旧 `speak.trigger` 保持有效模式：`live`→`auto`（现码 `live` 即 `auto`）、`off`→`off`、其余→`hold`
///   （不能一律写 `hold`：否则 `live` 用户会突变成按键翻译；也不能让 schema 新默认 `off` 悄悄把在用的人变成"不翻译"）；
/// - 已存在的键一律不动（显式值永远不动）；场景/预设里带 `speak.mode`/`speak.trigger` 的不改写；
/// - 幂等；只写 `speak.mode` 与 `schema_version`。
///
/// V2-11（11 号向导 4 步）：`onboarding.step` 的旧 V1 顺序（1 检查 / 2 授权 / 3 AI / 4 试听）映射到新顺序
/// （1 欢迎 / 2 翻译 / 3 发言方式 / 4 自测）：旧1→4、旧2→1、旧3→2、旧4→3（02 §5.3，表驱动见 `map_legacy_onboarding_step`）。
/// 其他值（缺省、5/6、非整数）原样保留；`done_steps` / `later_steps` 旧值不动（`models|vmic|voice|guide|rehearsal` 仍有效）。
/// 只对 `schema_version` < 4 的文件执行一次；重复执行幂等（新值 1..4 再映射会被误判，因此版本号守卫是必要的）。
pub fn migrate_v3_to_v4(mut v: Value) -> Result<Value, MigrateError> {
    let root = v.as_object_mut().ok_or(MigrateError::NotObject)?;
    if let Some(ob) = root.get_mut("onboarding").and_then(Value::as_object_mut) {
        if let Some(step) = ob.get("step").and_then(Value::as_u64) {
            if let Some(new) = map_legacy_onboarding_step(step) {
                ob.insert("step".into(), json!(new));
            }
        }
    }
    root.insert("schema_version".into(), json!(4));
    Ok(v)
}

/// v4 → v5（R7 / X15）：取消音色克隆，读取时按当前 schema 剔除已删除的键；
/// 同时剔除已砍掉的悬浮球配置（`subtitle` 下的 `ball` 整段、`hotkeys.toggle_ball`；2026-11-11 裁定）。
///
/// - `speak.voice` 缺省或旧值 `clone` → `fixed`，其余显式值保留；
/// - `voice` / `perf` / `tier_defaults.<档>` / 场景 `values.*` 中 schema 不认识的旧键统一剔除；
/// - `device.tier_rules` 是自由对象（schema 未列属性），单独剔除两个已无消费者的克隆阈值键；
/// - `onboarding.done_steps` / `later_steps` 去掉 `selftest`；
/// - 删 `subtitle` 下的 `ball` 段与 `hotkeys.toggle_ball`（悬浮球已砍）。
///
/// 不剔除这些键会命中 schema 的 `additionalProperties:false`，加载时报 `E_CONFIG_CORRUPT`。
/// 幂等：重复执行只在版本号上无变化。
pub fn migrate_v4_to_v5(mut v: Value) -> Result<Value, MigrateError> {
    if v.as_object().is_none() {
        return Err(MigrateError::NotObject);
    }

    if let Some(sp) = v.pointer_mut("/speak").and_then(Value::as_object_mut) {
        match sp.get("voice").and_then(Value::as_str) {
            Some("clone") | None => {
                sp.insert("voice".into(), json!("fixed"));
            }
            Some(_) => {}
        }
    }
    if let Some(scenes) = v.get_mut("scenes").and_then(Value::as_array_mut) {
        for scene in scenes {
            if let Some(sp) = scene
                .pointer_mut("/values/speak")
                .and_then(Value::as_object_mut)
            {
                if sp.get("voice").and_then(Value::as_str) == Some("clone") {
                    sp.insert("voice".into(), json!("fixed"));
                }
            }
        }
    }

    prune_unknown(&mut v, crate::config::schema_value());

    if let Some(tr) = v
        .pointer_mut("/device/tier_rules")
        .and_then(Value::as_object_mut)
    {
        tr.remove("clone_ok_s");
        tr.remove("clone_bad_s");
    }
    if let Some(ob) = v.get_mut("onboarding").and_then(Value::as_object_mut) {
        for k in ["done_steps", "later_steps"] {
            if let Some(list) = ob.get_mut(k).and_then(Value::as_array_mut) {
                list.retain(|step| step.as_str() != Some("selftest"));
            }
        }
    }
    if let Some(sub) = v.get_mut("subtitle").and_then(Value::as_object_mut) {
        sub.remove("ball");
    }
    if let Some(hk) = v.get_mut("hotkeys").and_then(Value::as_object_mut) {
        hk.remove("toggle_ball");
    }

    if let Some(root) = v.as_object_mut() {
        root.insert("schema_version".into(), json!(5));
    }
    Ok(v)
}

/// v5 → v6：组合与偏好持久化、首启两层状态与包型说明（spec §6.6 / §6.10）。
///
/// - `onboarding.guided`：已有 `done=true` → `true`；`onboarding` 整块缺失（早于引导的旧配置）→ `true`，不补四步；
///   其余保持 `false`。已有 `pending` 不覆盖；`done=true` 且缺 `pending` 时写 `[]`。
/// - `models.plan` 缺省 `recommended`；`models.slots` / `models.preferences` 缺省 `{}`。
/// - `devices.virtual_mic_ack` 缺省 `false`；`ui.pack_notice` 缺省 `null`。
/// - 已有值一律不覆盖（幂等）；只改版本号与缺失键。
pub fn migrate_v5_to_v6(mut v: Value) -> Result<Value, MigrateError> {
    let root = v.as_object_mut().ok_or(MigrateError::NotObject)?;

    match root.get_mut("onboarding").and_then(Value::as_object_mut) {
        Some(ob) => {
            let done = ob.get("done").and_then(Value::as_bool).unwrap_or(false);
            if !ob.contains_key("guided") {
                ob.insert("guided".into(), json!(done));
            }
            if done && !ob.contains_key("pending") {
                ob.insert("pending".into(), json!([]));
            }
        }
        None => {
            // 没有 onboarding 块 = 远早于引导的配置：视为已经看过引导，不补一次四步。
            root.insert("onboarding".into(), json!({ "guided": true }));
        }
    }

    let models = match root.get_mut("models").and_then(Value::as_object_mut) {
        Some(m) => m,
        None => {
            root.insert("models".into(), json!({}));
            root.get_mut("models")
                .and_then(Value::as_object_mut)
                .ok_or(MigrateError::NotObject)?
        }
    };
    if !models.contains_key("plan") {
        models.insert("plan".into(), json!("recommended"));
    }
    if !models.contains_key("slots") {
        models.insert("slots".into(), json!({}));
    }
    if !models.contains_key("preferences") {
        models.insert("preferences".into(), json!({}));
    }

    let devices = match root.get_mut("devices").and_then(Value::as_object_mut) {
        Some(d) => d,
        None => {
            root.insert("devices".into(), json!({}));
            root.get_mut("devices")
                .and_then(Value::as_object_mut)
                .ok_or(MigrateError::NotObject)?
        }
    };
    if !devices.contains_key("virtual_mic_ack") {
        devices.insert("virtual_mic_ack".into(), json!(false));
    }

    let ui = match root.get_mut("ui").and_then(Value::as_object_mut) {
        Some(u) => u,
        None => {
            root.insert("ui".into(), json!({}));
            root.get_mut("ui")
                .and_then(Value::as_object_mut)
                .ok_or(MigrateError::NotObject)?
        }
    };
    if !ui.contains_key("pack_notice") {
        ui.insert("pack_notice".into(), Value::Null);
    }

    root.insert("schema_version".into(), json!(6));
    Ok(v)
}

/// v6 → v7：加宽翻译上下文（轮数与字符预算）。
///
/// 只有「存储值等于旧 schema 默认」才视为用户没设过：轮数 `4` 按档位改成 8（A/B）或 5（C），
/// 字符预算 `400` 改成 `derive_context_chars(生效轮数)`。其它存储值一律是用户显式设置，不动。
/// 缺键按旧默认处理（每次保存都会写入 schema 补齐值，缺键在真实文件里几乎只可能是从未写过）。
/// **迁移自己解析别名**：`apply_key_aliases` 在 `migrate_config` 之后才跑，别名-only 的旧配置在
/// 迁移时没有权威键可读；这里按 `apply_key_aliases` 的表序（listen → speak）取第一个，并写入权威键。
/// 档位读 `device.detected_tier`（`auto`/缺省按 A），不看 `perf.tier_override`（报告口径，不是机器能力）。
///
/// 幂等：迁移后的轮数不是 4、字符不是 400，再次调用无改动（只重写版本号）。
pub fn migrate_v6_to_v7(mut v: Value) -> Result<Value, MigrateError> {
    if v.as_object().is_none() {
        return Err(MigrateError::NotObject);
    }
    const OLD_TURNS: u64 = 4;
    const OLD_CHARS: u64 = 400;
    const TURNS_PTR: &str = "/llm/tasks/translate/ctx_turns";
    const CHARS_PTR: &str = "/llm/tasks/translate/ctx_max_chars";
    /// 与 [`apply_key_aliases`] 的同目标别名顺序一致。
    const ALIASES: [&str; 2] = ["/listen/context_turns", "/speak/context_turns"];

    let tier_c = v.pointer("/device/detected_tier").and_then(Value::as_str) == Some("C");
    let tier_turns = crate::config::context_turns_for_tier(tier_c) as u64;

    // 权威键优先；只有它缺失时才读别名。
    let (stored_turns, turns_present) = match v.pointer(TURNS_PTR) {
        Some(val) => (val.as_u64(), true),
        None => match ALIASES
            .iter()
            .find_map(|p| v.pointer(p).map(|val| (val.as_u64(), p)))
        {
            Some((n, _)) => (n, true),
            None => (None, false),
        },
    };
    let new_turns = match stored_turns {
        Some(OLD_TURNS) => Some(tier_turns),
        Some(n) => Some(n),
        // 键缺失 = 从未写过，按旧默认处理；键存在但类型不对则留给 schema 校验，不静默覆盖。
        None if !turns_present => Some(tier_turns),
        None => None,
    };
    if let Some(n) = new_turns {
        set_pointer(&mut v, TURNS_PTR, json!(n));
    }
    let effective_turns = new_turns.or(stored_turns);

    let (stored_chars, chars_present) = match v.pointer(CHARS_PTR) {
        Some(val) => (val.as_u64(), true),
        None => (None, false),
    };
    let new_chars = match (stored_chars, chars_present) {
        (Some(OLD_CHARS), _) | (None, false) => {
            effective_turns.map(|t| crate::config::derive_context_chars(t as usize) as u64)
        }
        _ => None,
    };
    if let Some(c) = new_chars {
        set_pointer(&mut v, CHARS_PTR, json!(c));
    }

    if let Some(root) = v.as_object_mut() {
        root.insert("schema_version".into(), json!(7));
    }
    Ok(v)
}

/// 按 schema 的 `properties` 递归剔除不认识的键；`additionalProperties` 为对象 schema
/// （map 型节点，如 `llm.backends`）时只递归、不剔除。
fn prune_unknown(v: &mut Value, s: &Value) {
    match v {
        Value::Object(obj) => {
            if let Some(props) = s.get("properties").and_then(Value::as_object) {
                if !props.is_empty() {
                    let map_like = s.get("additionalProperties").is_some_and(Value::is_object);
                    let strict =
                        !map_like && s.get("additionalProperties") != Some(&Value::Bool(true));
                    if strict {
                        obj.retain(|k, _| props.contains_key(k));
                    }
                    for (k, child) in obj.iter_mut() {
                        if let Some(ps) = props.get(k) {
                            prune_unknown(child, ps);
                        }
                    }
                }
            } else if let Some(ap) = s.get("additionalProperties").filter(|a| a.is_object()) {
                for child in obj.values_mut() {
                    prune_unknown(child, ap);
                }
            }
        }
        Value::Array(arr) => {
            if let Some(items) = s.get("items") {
                for child in arr.iter_mut() {
                    prune_unknown(child, items);
                }
            }
        }
        _ => {}
    }
}

/// 旧向导步骤号 → 新向导步骤号（表驱动；`None` = 不映射，原样保留）。
pub fn map_legacy_onboarding_step(old: u64) -> Option<u64> {
    match old {
        1 => Some(4),
        2 => Some(1),
        3 => Some(2),
        4 => Some(3),
        _ => None,
    }
}

pub fn migrate_v2_to_v3(mut v: Value) -> Result<Value, MigrateError> {
    let root = v.as_object_mut().ok_or(MigrateError::NotObject)?;
    let trigger = root
        .get("speak")
        .and_then(|s| s.get("trigger"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let speak = root.entry("speak").or_insert_with(|| json!({}));
    if let Some(sp) = speak.as_object_mut() {
        if !sp.contains_key("mode") {
            let mode = match trigger.as_deref() {
                Some("live") => "auto",
                Some("off") => "off",
                _ => "hold",
            };
            sp.insert("mode".into(), json!(mode));
        }
    }
    root.insert("schema_version".into(), json!(3));
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;

    /// v2→v3 表驱动（07 §C-21）：(输入 speak 片段, 期望 speak.mode)。
    #[test]
    fn v2_to_v3_table() {
        let cases: Vec<(&str, Value, &str)> = vec![
            (
                "缺 mode+trigger=hold→hold",
                json!({"speak":{"trigger":"hold"}}),
                "hold",
            ),
            (
                "缺 mode+trigger=toggle→hold",
                json!({"speak":{"trigger":"toggle"}}),
                "hold",
            ),
            (
                "缺 mode+trigger=live→auto（有效模式不变）",
                json!({"speak":{"trigger":"live"}}),
                "auto",
            ),
            (
                "缺 mode+trigger=off→off",
                json!({"speak":{"trigger":"off"}}),
                "off",
            ),
            ("缺 mode 缺 trigger→hold", json!({"speak":{}}), "hold"),
            ("缺整个 speak→hold", json!({}), "hold"),
            (
                "显式 auto 不动",
                json!({"speak":{"mode":"auto","trigger":"hold"}}),
                "auto",
            ),
            (
                "显式 hold 不动（即便 trigger=live）",
                json!({"speak":{"mode":"hold","trigger":"live"}}),
                "hold",
            ),
        ];
        for (name, mut input, mode) in cases {
            input["schema_version"] = json!(2);
            let out = migrate_v2_to_v3(input.clone()).unwrap();
            assert_eq!(out["schema_version"], 3, "{name}");
            assert_eq!(out["speak"]["mode"], mode, "{name}");
            // 幂等 + 能被 schema 接受
            assert_eq!(migrate_v2_to_v3(out.clone()).unwrap(), out, "{name} 幂等");
            assert!(
                Config::from_value(
                    migrate_v6_to_v7(
                        migrate_v5_to_v6(migrate_v4_to_v5(migrate_v3_to_v4(out).unwrap()).unwrap())
                            .unwrap()
                    )
                    .unwrap()
                )
                .is_ok(),
                "{name} schema"
            );
        }
    }

    /// v3→v4 表驱动（V2-11）：旧 V1 步骤号 → 新步骤号；其他值与 done/later 旧值不动。
    #[test]
    fn v3_to_v4_onboarding_step_table() {
        for (old, new) in [
            (1u64, Some(4u64)),
            (2, Some(1)),
            (3, Some(2)),
            (4, Some(3)),
            (0, None),
            (5, None),
            (6, None),
        ] {
            assert_eq!(map_legacy_onboarding_step(old), new, "old={old}");
        }
        let input = json!({"schema_version":3,
            "onboarding":{"step":1,"done":false,"done_steps":["models","vmic","perms"],"later_steps":["voice"]}});
        let out = migrate_v3_to_v4(input).unwrap();
        assert_eq!(out["schema_version"], 4);
        assert_eq!(out["onboarding"]["step"], 4);
        assert_eq!(
            out["onboarding"]["done_steps"],
            json!(["models", "vmic", "perms"])
        );
        assert_eq!(out["onboarding"]["later_steps"], json!(["voice"]));
        // 幂等：版本已是 4 时 `migrate_config` 不再调用；直接再跑一次映射也必须只在 v3 输入上生效（守卫在调用方）
        assert!(Config::from_value(
            migrate_v6_to_v7(migrate_v5_to_v6(migrate_v4_to_v5(out).unwrap()).unwrap()).unwrap()
        )
        .is_ok());
    }

    /// 没有 onboarding 段或 step 缺省：只升版本号，不凭空写入向导进度。
    #[test]
    fn v3_to_v4_without_onboarding_only_bumps_version() {
        let out = migrate_v3_to_v4(json!({"schema_version":3})).unwrap();
        assert_eq!(out, json!({"schema_version":4}));
        assert_eq!(migrate_v3_to_v4(json!([])), Err(MigrateError::NotObject));
    }

    #[test]
    fn v2_to_v3_keeps_other_keys_and_scene_modes() {
        let input = json!({"schema_version":2,
            "scenes":[{"id":"a","name":"A","patch":{"speak":{"mode":"auto"}}}],
            "speak":{"trigger":"toggle","confirm":false}});
        let out = migrate_v2_to_v3(input).unwrap();
        assert_eq!(out["speak"]["confirm"], false);
        assert_eq!(out["speak"]["mode"], "hold");
        assert_eq!(out["scenes"][0]["patch"]["speak"]["mode"], "auto");
        assert_eq!(migrate_v2_to_v3(json!([])), Err(MigrateError::NotObject));
    }

    /// `speak.voice` 缺省或已是 `fixed` / 其它显式值：缺省与 `clone` 写 fixed，显式值保留。
    #[test]
    fn migrate_v4_to_v5_speak_voice_defaults_to_fixed() {
        for (input, want) in [
            (json!({"schema_version": 4, "speak": {}}), "fixed"),
            (json!({"schema_version": 4}), "fixed"),
            (
                json!({"schema_version": 4, "speak": {"voice": "fixed"}}),
                "fixed",
            ),
        ] {
            let out = migrate_v4_to_v5(input).unwrap();
            let cfg = Config::from_value(migrate_v6_to_v7(migrate_v5_to_v6(out).unwrap()).unwrap())
                .unwrap();
            assert_eq!(cfg.get_str("speak.voice"), Some(want));
        }
        assert_eq!(migrate_v4_to_v5(json!([])), Err(MigrateError::NotObject));
    }

    #[test]
    fn chain_from_v1_reaches_current() {
        let out = migrate_config(v1(), 1).unwrap();
        assert_eq!(out["schema_version"], 7);
        assert_eq!(out["speak"]["mode"], "hold");
    }

    fn v1() -> Value {
        json!({
            "schema_version": 1,
            "translate": {"provider": "deepseek", "base_url": "https://api.deepseek.com", "model": "deepseek-chat",
                          "api_key_ref": "keychain:llm_deepseek", "timeout_s": 10, "max_retries": 1},
            "subtitle": {"click_through": true, "max_lines": 6},
            "speak": {"max_record_s": 90}
        })
    }

    #[test]
    fn v1_to_v2_basic() {
        let out = migrate_v1_to_v2(v1()).unwrap();
        assert_eq!(out["schema_version"], 2);
        assert_eq!(out["llm"]["backends"]["default"]["model"], "deepseek-chat");
        assert_eq!(out["llm"]["backends"]["default"]["kind"], "deepseek");
        assert_eq!(out["llm"]["tasks"]["translate"]["primary"], "default");
        assert!(out["translate"].get("provider").is_none());
        assert_eq!(out["translate"]["timeout_s"], 10);
        assert_eq!(out["subtitle"].get("click_through"), None);
        assert_eq!(out["subtitle"]["max_lines"], 4);
        assert_eq!(out["speak"]["max_record_s"], 90);
        assert!(Config::from_value(
            migrate_v6_to_v7(
                migrate_v5_to_v6(
                    migrate_v4_to_v5(migrate_v3_to_v4(migrate_v2_to_v3(out).unwrap()).unwrap())
                        .unwrap()
                )
                .unwrap()
            )
            .unwrap()
        )
        .is_ok());
    }

    #[test]
    fn click_through_dropped_and_clamp_low() {
        let out = migrate_v1_to_v2(
            json!({"schema_version":1,"subtitle":{"click_through":false,"max_lines":1}}),
        )
        .unwrap();
        assert_eq!(out["subtitle"].get("click_through"), None);
        assert_eq!(out["subtitle"]["max_lines"], 2);
    }

    #[test]
    fn fallback_object_and_string() {
        let mut a = v1();
        a["translate"]["fallback"] =
            json!({"provider": "ollama", "base_url": "http://127.0.0.1:11434", "model": "qwen"});
        let out = migrate_v1_to_v2(a).unwrap();
        assert_eq!(out["llm"]["backends"]["fallback"]["kind"], "ollama");
        assert_eq!(out["llm"]["tasks"]["translate"]["fallback"], "fallback");
        assert!(Config::from_value(
            migrate_v6_to_v7(
                migrate_v5_to_v6(
                    migrate_v4_to_v5(migrate_v3_to_v4(migrate_v2_to_v3(out).unwrap()).unwrap())
                        .unwrap()
                )
                .unwrap()
            )
            .unwrap()
        )
        .is_ok());

        let mut b = v1();
        b["translate"]["fallback"] = json!("deepseek-reasoner");
        let out = migrate_v1_to_v2(b).unwrap();
        assert_eq!(
            out["llm"]["backends"]["fallback"]["model"],
            "deepseek-reasoner"
        );
        assert_eq!(
            out["llm"]["backends"]["fallback"]["base_url"],
            "https://api.deepseek.com"
        );

        let mut c = v1();
        c["translate"]["fallback"] = json!("");
        let out = migrate_v1_to_v2(c).unwrap();
        assert!(out["llm"]["backends"].get("fallback").is_none());
        assert!(out["llm"]["tasks"]["translate"].get("fallback").is_none());
    }

    #[test]
    fn unknown_provider_becomes_openai_compat() {
        let out = migrate_v1_to_v2(
            json!({"schema_version":1,"translate":{"provider":"weird","model":"m"}}),
        )
        .unwrap();
        assert_eq!(out["llm"]["backends"]["default"]["kind"], "openai_compat");
    }

    #[test]
    fn empty_v1_gets_only_version_bump() {
        let out = migrate_v1_to_v2(json!({"schema_version":1})).unwrap();
        assert_eq!(out, json!({"schema_version":2}));
        assert!(Config::from_value(
            migrate_v6_to_v7(
                migrate_v5_to_v6(
                    migrate_v4_to_v5(migrate_v3_to_v4(migrate_v2_to_v3(out).unwrap()).unwrap())
                        .unwrap()
                )
                .unwrap()
            )
            .unwrap()
        )
        .is_ok());
    }

    #[test]
    fn idempotent() {
        let once = migrate_v1_to_v2(v1()).unwrap();
        let twice = migrate_v1_to_v2(once.clone()).unwrap();
        assert_eq!(once, twice);
    }

    #[test]
    fn existing_llm_not_overwritten() {
        let mut a = v1();
        a["llm"] = json!({"backends": {"default": {"kind": "ollama", "base_url": "http://localhost:1", "model": "x", "api_key": ""}}});
        let out = migrate_v1_to_v2(a).unwrap();
        assert_eq!(out["llm"]["backends"]["default"]["kind"], "ollama");
    }

    #[test]
    fn errors() {
        assert_eq!(migrate_v1_to_v2(json!([])), Err(MigrateError::NotObject));
        assert_eq!(
            migrate_config(json!({}), 0),
            Err(MigrateError::UnknownVersion(0))
        );
        // 已是当前版本：原样返回，不追加键
        assert_eq!(migrate_config(json!({"a":1}), 7), Ok(json!({"a":1})));
    }

    #[test]
    fn legacy_api_key_ref_dropped_not_migrated() {
        let out = migrate_v1_to_v2(v1()).unwrap();
        let b = &out["llm"]["backends"]["default"];
        assert_eq!(b["api_key"], "");
        assert!(b.get("api_key_ref").is_none());
        assert!(!out.to_string().contains("keychain"));
    }

    #[test]
    fn click_through_removal_is_idempotent() {
        let mut v = serde_json::json!({
            "subtitle": {"enabled": true, "click_through": "full", "font_size": 20}
        });
        assert!(apply_click_through_removal(&mut v));
        assert_eq!(v.pointer("/subtitle/click_through"), None);
        assert_eq!(
            v.pointer("/subtitle/enabled"),
            Some(&serde_json::json!(true))
        );
        assert!(!apply_click_through_removal(&mut v), "第二次无改动");
    }

    #[test]
    fn hotkeys_discard_removal_keeps_other_hotkeys_and_is_idempotent() {
        let mut v = serde_json::json!({
            "hotkeys": {"discard": "Escape", "send": "Return", "confirm_discard": "Cmd+Backspace"}
        });
        assert!(apply_hotkeys_discard_removal(&mut v));
        assert_eq!(v.pointer("/hotkeys/discard"), None);
        assert_eq!(
            v.pointer("/hotkeys/send"),
            Some(&serde_json::json!("Return"))
        );
        assert_eq!(
            v.pointer("/hotkeys/confirm_discard"),
            Some(&serde_json::json!("Cmd+Backspace"))
        );
        assert!(!apply_hotkeys_discard_removal(&mut v), "第二次无改动");
    }

    #[test]
    fn strip_legacy_key_refs_cleans_v2_and_is_idempotent() {
        let mut v = json!({"schema_version":2,"llm":{"backends":{"d":{"kind":"deepseek","api_key_ref":"keychain:x","api_key":"k"}}},"subtitle":{"enabled":true,"ball":{"enabled":true}},"hotkeys":{"cancel":"x","toggle_ball":"y"}});
        assert!(strip_legacy_key_refs(&mut v));
        assert!(v["llm"]["backends"]["d"].get("api_key_ref").is_none());
        assert_eq!(v["llm"]["backends"]["d"]["api_key"], "k");
        assert!(v["subtitle"].get("ball").is_none());
        assert!(v["hotkeys"].get("toggle_ball").is_none());
        assert_eq!(v["subtitle"]["enabled"], true);
        assert_eq!(v["hotkeys"]["cancel"], "x");
        assert!(!strip_legacy_key_refs(&mut v));
        assert!(Config::from_value(
            migrate_v6_to_v7(
                migrate_v5_to_v6(
                    migrate_v4_to_v5(migrate_v3_to_v4(migrate_v2_to_v3(v).unwrap()).unwrap())
                        .unwrap()
                )
                .unwrap()
            )
            .unwrap()
        )
        .is_ok());
    }

    /// 已是当前版本（v5）的旧配置也带球键：加载入口必须先剔除，否则 schema 判 unknown → 配置损坏。
    #[test]
    fn strip_legacy_key_refs_cleans_current_version_ball_keys() {
        let mut v = json!({"schema_version":7,"subtitle":{"ball":{"enabled":true,"hidden":true}},"hotkeys":{"toggle_ball":"Ctrl+Alt+B"}});
        assert!(strip_legacy_key_refs(&mut v));
        assert!(Config::from_value(v).is_ok());
    }

    /// 2026-11-25 删除 `translate.auto_terms` 后，已落盘的当前版本配置仍带该键：清理幂等，且校验入口直接吃掉。
    #[test]
    fn strip_legacy_key_refs_cleans_current_version_removed_auto_terms() {
        let mut v = json!({"schema_version":7,"translate":{"auto_terms":true,"timeout_s":15}});
        assert!(strip_legacy_key_refs(&mut v));
        assert!(v["translate"].get("auto_terms").is_none());
        assert_eq!(v["translate"]["timeout_s"], 15);
        assert!(!strip_legacy_key_refs(&mut v));
        let ok = Config::from_value(json!({"schema_version":7,"translate":{"auto_terms":true}}))
            .expect("removed key must not fail validation");
        assert!(ok.get("translate.auto_terms").is_none());
    }

    /// 「说话并入字幕」（2026-11-25）：旧 `listen.output` 三态读时映射为 `listen.voice` 布尔，幂等。
    /// 规格要求的映射：subtitle→翻译字幕开、both→两开、voice→两开（仅朗读不再存在）、旧旁听关→两关。
    #[test]
    fn listen_output_migrates_to_voice_boolean_and_is_idempotent() {
        let cases = [
            (
                "旧默认（旁听关 + 仅字幕）",
                json!({"enabled": false, "output": "subtitle"}),
                false,
                false,
            ),
            (
                "旁听开 + 仅字幕",
                json!({"enabled": true, "output": "subtitle"}),
                true,
                false,
            ),
            (
                "旁听开 + 字幕朗读",
                json!({"enabled": true, "output": "both"}),
                true,
                true,
            ),
            (
                "仅朗读（已废止，按两开留痕）",
                json!({"enabled": true, "output": "voice"}),
                true,
                true,
            ),
            (
                "旁听关但旧值 voice：旧三态从未生效，不凭空打开",
                json!({"enabled": false, "output": "voice"}),
                false,
                false,
            ),
        ];
        for (name, listen, want_enabled, want_voice) in cases {
            let mut v = json!({"schema_version": 7, "listen": listen});
            assert!(apply_listen_consumer_migration(&mut v), "{name}");
            assert!(v["listen"].get("output").is_none(), "{name}");
            let c = Config::from_value(v.clone()).expect(name);
            assert_eq!(
                c.get_bool("listen.enabled").unwrap_or(false),
                want_enabled,
                "{name}"
            );
            assert_eq!(
                c.get_bool("listen.voice").unwrap_or(false),
                want_voice,
                "{name}"
            );
            assert!(
                !apply_listen_consumer_migration(&mut v),
                "{name}: 第二次应无改动"
            );
        }
    }

    /// 已有 `listen.voice` 的新配置不被旧 `output` 覆盖；经真实加载入口也不判损坏。
    #[test]
    fn listen_output_migration_keeps_existing_voice_and_loads_clean() {
        let mut v = json!({"schema_version": 7,
            "listen": {"enabled": true, "voice": false, "output": "both"}});
        assert!(apply_listen_consumer_migration(&mut v));
        assert_eq!(v["listen"]["voice"], false, "显式 voice 优先");
        drop(v);

        let text =
            json!({"schema_version": 7, "listen": {"enabled": true, "output": "both"}}).to_string();
        let crate::config::LoadOutcome::Ok { config, .. } = Config::load_str(&text) else {
            panic!("当前版本带 listen.output 的配置应加载成功");
        };
        assert_eq!(config.get_bool("listen.voice"), Some(true));
        assert!(config.get("listen.output").is_none());
    }

    /// 2026-11-25 删除 `voice.listen_speed` / `perf.asr_tier`（票 04）：已落盘的当前版本配置仍带这些键，加载入口先剔除；
    /// `tier_defaults` 里的同名字段也清掉（否则「恢复推荐」会把已删键写回 `perf`）。
    #[test]
    fn strip_legacy_key_refs_cleans_removed_dead_controls() {
        let mut v = json!({
            "schema_version": 7,
            "voice": {"listen_speed": 1.75, "speed": 1.1},
            "perf": {"asr_tier": "high", "asr_share": "auto"},
            "tier_defaults": {
                "A": {"asr_tier": "high", "asr_share": "on"},
                "B": {"asr_tier": "high"}
            }
        });
        assert!(strip_legacy_key_refs(&mut v));
        assert!(v["voice"].get("listen_speed").is_none());
        assert_eq!(v["voice"]["speed"], 1.1);
        assert!(v["perf"].get("asr_tier").is_none());
        assert_eq!(v["perf"]["asr_share"], "auto");
        assert!(v["tier_defaults"]["A"].get("asr_tier").is_none());
        assert_eq!(v["tier_defaults"]["A"]["asr_share"], "on");
        assert!(v["tier_defaults"]["B"].get("asr_tier").is_none());
        assert!(!strip_legacy_key_refs(&mut v), "清理必须幂等");
        let ok = Config::from_value(json!({
            "schema_version": 7,
            "voice": {"listen_speed": 2.0},
            "perf": {"asr_tier": "high"}
        }))
        .expect("removed keys must not fail validation");
        assert!(ok.get("voice.listen_speed").is_none());
        assert!(ok.get("perf.asr_tier").is_none());
    }

    /// 2026-11-28 删除 `link.cloud.idle_ms` / `link.cloud.max_reconnects` 后，已落盘的当前版本
    /// 配置仍带这两个键：读时剔除、幂等；`keepalive_ms` 保留（已接心跳），不被误删。
    #[test]
    fn strip_legacy_key_refs_cleans_removed_cloud_tuning_keys() {
        let mut v = json!({
            "schema_version": 7,
            "link": {"cloud": {
                "keepalive_ms": 5000,
                "idle_ms": 6000,
                "max_reconnects": 7,
                "fallback_local": false
            }}
        });
        assert!(strip_legacy_key_refs(&mut v));
        let cloud = &v["link"]["cloud"];
        assert!(cloud.get("idle_ms").is_none());
        assert!(cloud.get("max_reconnects").is_none());
        assert_eq!(cloud["keepalive_ms"], 5000);
        assert_eq!(cloud["fallback_local"], false);
        assert!(!strip_legacy_key_refs(&mut v), "清理必须幂等");
        let ok = Config::from_value(json!({
            "schema_version": 7,
            "link": {"cloud": {"idle_ms": 3000, "max_reconnects": 2}}
        }))
        .expect("removed keys must not fail validation");
        assert!(ok.get("link.cloud.idle_ms").is_none());
        assert!(ok.get("link.cloud.max_reconnects").is_none());
    }

    #[test]
    fn chain_from_v1() {
        let out = migrate_config(v1(), 1).unwrap();
        assert_eq!(out["schema_version"], 7);
    }

    /// `subtitle.enabled` 缺键按 schema 默认 **true**（2026-11-25「说话并入字幕」——字幕窗默认显示；
    /// 取代 2026-11-06/UX-8 的「缺键一律 false」）。迁移不写这个键，只由加载期补齐逻辑落默认值。
    /// 表驱动 (名称, 磁盘原文)；经真实入口 `Config::load_str`。
    #[test]
    fn missing_subtitle_enabled_follows_schema_default_true() {
        use crate::config::LoadOutcome;
        let cases: Vec<(&str, Value)> = vec![
            (
                "老用户：向导已完成、缺键",
                json!({"schema_version":4,"onboarding":{"done":true}}),
            ),
            (
                "老用户：留下过字幕窗位置",
                json!({"schema_version":4,"subtitle":{"pos":{"x":10,"y":20}}}),
            ),
            (
                "没完成向导（缺键）",
                json!({"schema_version":4,"onboarding":{"done":false}}),
            ),
            ("空配置", json!({"schema_version":4})),
            (
                "v3 老用户经迁移链",
                json!({"schema_version":3,"onboarding":{"done":true}}),
            ),
        ];
        for (name, input) in cases {
            let LoadOutcome::Ok { config, .. } = Config::load_str(&input.to_string()) else {
                panic!("{name}: 应成功加载");
            };
            assert_eq!(config.get_bool("subtitle.enabled"), Some(true), "{name}");
        }
    }

    /// 显式值一律尊重：用户自己开过（true）重新加载仍是 true。
    #[test]
    fn explicit_subtitle_enabled_is_respected() {
        use crate::config::LoadOutcome;
        let input =
            json!({"schema_version":4,"onboarding":{"done":true},"subtitle":{"enabled":true}});
        let LoadOutcome::Ok { config, .. } = Config::load_str(&input.to_string()) else {
            panic!("应成功加载");
        };
        assert_eq!(config.get_bool("subtitle.enabled"), Some(true));
    }

    // ───────────── N-1126 出声来源迁移 ─────────────

    #[test]
    fn voice_migration_old_fixed_default_freezes_legacy_kokoro_defaults() {
        let mut v = json!({"schema_version":7,"speak":{"voice":"fixed"}});
        assert!(apply_voice_engine_migration(&mut v));
        assert_eq!(v.pointer("/voice/engine"), Some(&json!("kokoro")));
        assert_eq!(v.pointer("/voice/zh_kokoro_voice"), Some(&json!("25")));
        assert_eq!(v.pointer("/voice/en_kokoro_voice"), Some(&json!("0")));
        // 幂等：已有 engine 键后不再改动。
        assert!(!apply_voice_engine_migration(&mut v));
    }

    #[test]
    fn voice_migration_freezes_explicit_old_voice_id() {
        let mut v =
            json!({"schema_version":7,"speak":{"voice":"fixed"},"voice":{"fixed_voice":"46"}});
        assert!(apply_voice_engine_migration(&mut v));
        assert_eq!(v.pointer("/voice/engine"), Some(&json!("kokoro")));
        assert_eq!(v.pointer("/voice/zh_kokoro_voice"), Some(&json!("46")));
        assert_eq!(v.pointer("/voice/en_kokoro_voice"), Some(&json!("46")));

        // 非法/越界 fixed_voice 按旧默认 25/0。
        let mut bad =
            json!({"schema_version":7,"speak":{"voice":"fixed"},"voice":{"fixed_voice":"999"}});
        assert!(apply_voice_engine_migration(&mut bad));
        assert_eq!(bad.pointer("/voice/zh_kokoro_voice"), Some(&json!("25")));
        assert_eq!(bad.pointer("/voice/en_kokoro_voice"), Some(&json!("0")));
    }

    #[test]
    fn voice_migration_non_fixed_or_existing_engine_gets_auto_or_untouched() {
        let mut v = json!({"schema_version":7,"speak":{"voice":"other"}});
        assert!(apply_voice_engine_migration(&mut v));
        assert_eq!(v.pointer("/voice/engine"), Some(&json!("auto")));
        assert!(v.pointer("/voice/zh_kokoro_voice").is_none());

        // 没有 speak.voice 不算旧 fixed；已有 voice.engine 的配置完全不动。
        let mut absent = json!({"schema_version":7});
        assert!(apply_voice_engine_migration(&mut absent));
        assert_eq!(absent.pointer("/voice/engine"), Some(&json!("auto")));

        let mut explicit =
            json!({"schema_version":7,"speak":{"voice":"fixed"},"voice":{"engine":"melo"}});
        assert!(!apply_voice_engine_migration(&mut explicit));
        assert_eq!(explicit.pointer("/voice/engine"), Some(&json!("melo")));
    }

    #[test]
    fn config_load_applies_voice_migration_end_to_end() {
        use crate::config::LoadOutcome;
        let input = json!({"schema_version":7,"speak":{"voice":"fixed"}});
        let LoadOutcome::Ok { config, .. } = Config::load_str(&input.to_string()) else {
            panic!("应成功加载");
        };
        assert_eq!(config.get_str("voice.engine"), Some("kokoro"));
        assert_eq!(config.get_str("voice.zh_kokoro_voice"), Some("25"));
        assert_eq!(config.get_str("voice.en_kokoro_voice"), Some("0"));
    }
}
