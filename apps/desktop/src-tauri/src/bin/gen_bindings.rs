//! 导出 `bindings.ts`（不启动 Tauri）。用法：gen-bindings <输出路径>；由 scripts/gen-bindings.sh 调用。

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("用法：gen-bindings <输出路径>");
        std::process::exit(2);
    };
    if let Err(e) = ptt_app::ipc::export_bindings(&path) {
        eprintln!("导出失败：{e}");
        std::process::exit(1);
    }
}
