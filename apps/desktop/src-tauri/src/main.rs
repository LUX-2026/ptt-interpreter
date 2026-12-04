//! app 入口：薄层，仅启动 Tauri。

fn main() {
    if let Err(e) = ptt_app::run() {
        // 有意保留 eprintln：这里是 Tauri 构建/运行失败，发生在 `setup` 里日志初始化之前（或日志本身起不来），
        // 没有别的出口能让用户在终端看到原因；内容只有 Tauri 错误，不含识别/翻译文本与密钥。
        eprintln!("启动失败：{e}");
        std::process::exit(1);
    }
}
