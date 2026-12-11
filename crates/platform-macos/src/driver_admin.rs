//! 虚拟麦驱动的管理员操作（安装 pkg / 重启 coreaudiod）。
//!
//! 全部提权都走同一条 `osascript -e 'do shell script … with administrator privileges'`：
//! 用户取消时 AppleScript 以 `-128` 结束，必须映射为 [`AdminOutcome::Cancelled`]（不弹错误、不改状态），
//! 其余非零或起不来才是 [`AdminOutcome::Failed`]。
//!
//! 脚本拼装与错误分类是纯函数（任何平台可单测）；`osascript` 只在 [`NativeAdminRunner`] 里启动，
//! 测试用 [`AdminRunner`] 假实现，不弹真实密码框。

use ptt_platform::{AdminOutcome, DriverAdmin};
use std::path::Path;

/// AppleScript 用户取消的系统错误码。
const APPLE_CANCEL: &str = "-128";

/// 一次 `osascript` 调用的结果（只保留状态与 stderr，分类不需要 stdout）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminRun {
    pub success: bool,
    pub stderr: String,
}

/// `osascript` 的执行面：生产实现真启动进程，测试注入假实现。
pub trait AdminRunner: Send + Sync {
    fn run(&self, script: &str) -> std::io::Result<AdminRun>;
}

/// 真机实现：`osascript -e <script>`。
pub struct NativeAdminRunner;

impl AdminRunner for NativeAdminRunner {
    fn run(&self, script: &str) -> std::io::Result<AdminRun> {
        let out = std::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .output()?;
        Ok(AdminRun {
            success: out.status.success(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

pub struct MacDriverAdmin<R: AdminRunner = NativeAdminRunner> {
    runner: R,
}

impl MacDriverAdmin<NativeAdminRunner> {
    pub fn new() -> Self {
        Self {
            runner: NativeAdminRunner,
        }
    }
}

impl Default for MacDriverAdmin<NativeAdminRunner> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R: AdminRunner> MacDriverAdmin<R> {
    pub fn with_runner(runner: R) -> Self {
        Self { runner }
    }

    fn execute(&self, script: &str) -> AdminOutcome {
        match self.runner.run(script) {
            Ok(run) if run.success => AdminOutcome::Ok,
            Ok(run) => classify_admin_error(&run.stderr),
            // osascript 本身起不来（被删/权限异常）：与安装失败同等对待。
            Err(_) => AdminOutcome::Failed,
        }
    }
}

impl<R: AdminRunner> DriverAdmin for MacDriverAdmin<R> {
    fn install_pkg(&self, pkg: &Path, sha256: &str) -> AdminOutcome {
        self.execute(&install_script(pkg, sha256))
    }

    fn restart_audio_service(&self) -> AdminOutcome {
        self.execute(&restart_script())
    }
}

/// 安装脚本：先以 root 把用户态的包复制到一个只有 root 能改的目录、在那里重算 sha256 校验，
/// 再 `installer -pkg <root 副本> -target /`，成功后立即 `killall coreaudiod`（不必重启电脑）。
///
/// 复制 + 校验 + 安装都在同一个提权脚本里，只弹一次密码框。不能直接装用户态那份：清单校验发生在密码框之前，
/// 而密码框可以开很久，这段时间里同用户进程能把那个路径换成别的包（CWE-367）。
/// 重启失败不改变安装结果——`installer` 的退出码才是这一步的成败。
pub fn install_script(pkg: &Path, sha256: &str) -> String {
    let shell = format!(
        "set -e; \
         copy=\"$(mktemp -d /var/tmp/ptt-driver.XXXXXXXX)\"; \
         trap 'rm -rf \"$copy\"' EXIT; \
         cp {src} \"$copy/driver.pkg\"; \
         chmod 400 \"$copy/driver.pkg\"; \
         printf '%s  %s\\n' {sha} \"$copy/driver.pkg\" | /usr/bin/shasum -a 256 -c - >/dev/null; \
         /usr/sbin/installer -pkg \"$copy/driver.pkg\" -target /; \
         /usr/bin/killall coreaudiod || true",
        src = shell_quote(&pkg.to_string_lossy()),
        sha = shell_quote(sha256),
    );
    do_shell_script(
        &shell,
        "安装虚拟麦克风驱动需要管理员权限，装好后会重启系统音频服务，声音会中断 1-2 秒。",
    )
}

/// 重启脚本：`killall coreaudiod`，提示语预告 1-2 秒的声音中断。
pub fn restart_script() -> String {
    do_shell_script(
        "killall coreaudiod",
        "重启系统音频服务需要管理员权限，声音会中断 1-2 秒。",
    )
}

/// 非零退出时按 stderr 分类：AppleScript 的用户取消（`-128`）不是失败。
pub fn classify_admin_error(stderr: &str) -> AdminOutcome {
    if stderr.contains(APPLE_CANCEL) {
        AdminOutcome::Cancelled
    } else {
        AdminOutcome::Failed
    }
}

fn do_shell_script(shell: &str, prompt: &str) -> String {
    format!(
        "do shell script \"{}\" with administrator privileges with prompt \"{}\"",
        applescript_escape(shell),
        applescript_escape(prompt)
    )
}

/// 路径进 shell 前用单引号包住，内部单引号按 `'\''` 转义。
fn shell_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', r"'\''"))
}

/// AppleScript 字符串字面量里 `\` 与 `"` 需要反斜杠转义。
fn applescript_escape(raw: &str) -> String {
    raw.replace('\\', r"\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Mutex;

    struct FakeRunner {
        result: Result<AdminRun, String>,
        seen: Mutex<Vec<String>>,
    }

    impl FakeRunner {
        fn ok() -> Self {
            Self {
                result: Ok(AdminRun {
                    success: true,
                    stderr: String::new(),
                }),
                seen: Mutex::new(Vec::new()),
            }
        }
        fn failing(stderr: &str) -> Self {
            Self {
                result: Ok(AdminRun {
                    success: false,
                    stderr: stderr.into(),
                }),
                seen: Mutex::new(Vec::new()),
            }
        }
    }

    impl AdminRunner for &FakeRunner {
        fn run(&self, script: &str) -> std::io::Result<AdminRun> {
            self.seen.lock().unwrap().push(script.to_string());
            match &self.result {
                Ok(r) => Ok(r.clone()),
                Err(_) => Err(std::io::Error::other("osascript missing")),
            }
        }
    }

    #[test]
    fn install_script_verifies_a_root_copy_before_installing() {
        let sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let s = install_script(&PathBuf::from("/tmp/vmic/BlackHole.pkg"), sha);
        assert!(s.starts_with("do shell script \"set -e; "));
        // 在提权脚本里复制到 root 侧随机目录并重算校验：密码框期间换包也装不进去（CWE-367）。
        assert!(s.contains("mktemp -d /var/tmp/ptt-driver.XXXXXXXX"), "{s}");
        assert!(s.contains("/usr/bin/shasum -a 256 -c -"), "{s}");
        assert!(s.contains(sha), "{s}");
        assert!(s.contains("cp '/tmp/vmic/BlackHole.pkg'"), "{s}");
        // 装的必须是 root 侧副本，不是用户态那份（脚本里的引号被 AppleScript 转义成 \"）。
        assert!(
            s.contains("installer -pkg \\\"$copy/driver.pkg\\\" -target /"),
            "{s}"
        );
        assert!(
            !s.contains("installer -pkg '/tmp/vmic/BlackHole.pkg'"),
            "{s}"
        );
        assert!(s.contains("trap 'rm -rf \\\"$copy\\\"' EXIT"), "{s}");
        // 装完必须重启 coreaudiod 才会枚举到新驱动，且只弹一次密码框。
        assert!(
            s.contains("/usr/bin/killall coreaudiod || true"),
            "安装脚本要在安装成功后重启系统音频服务：{s}"
        );
        assert_eq!(s.matches("with administrator privileges").count(), 1);
        // 提示语先说明声音会中断 1-2 秒（与引导文案一致）。
        assert!(s.contains("1-2 秒"), "{s}");
        assert!(s.contains("虚拟麦克风"), "{s}");
    }

    #[test]
    fn install_script_survives_quotes_in_path() {
        let s = install_script(
            &PathBuf::from("/tmp/it's \"odd\"/x.pkg"),
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        );
        // AppleScript 字面量里反斜杠再加一层，shell 最终收到 it'\''s "odd"。
        assert!(s.contains(r#"it'\\''s \"odd\""#));
    }

    #[test]
    fn restart_script_kills_coreaudiod_and_warns_about_dropout() {
        let s = restart_script();
        assert!(s.contains("killall coreaudiod"));
        assert!(s.contains("with administrator privileges"));
        assert!(s.contains("1-2 秒"));
    }

    #[test]
    fn cancel_error_is_cancelled_not_failed() {
        // osascript 原生报错形如：execution error: User canceled. (-128)
        assert_eq!(
            classify_admin_error("execution error: User canceled. (-128)"),
            AdminOutcome::Cancelled
        );
    }

    #[test]
    fn other_error_is_failed() {
        assert_eq!(
            classify_admin_error("installer: Error - the package path is invalid"),
            AdminOutcome::Failed
        );
    }

    #[test]
    fn install_success_maps_to_ok_and_passes_script() {
        let fake = FakeRunner::ok();
        let admin = MacDriverAdmin::with_runner(&fake);
        assert_eq!(
            admin.install_pkg(Path::new("/tmp/a.pkg"), "abcd"),
            AdminOutcome::Ok
        );
        let seen = fake.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].contains("cp '/tmp/a.pkg'"));
        assert!(seen[0].contains("printf '%s  %s\\\\n' 'abcd'"));
    }

    #[test]
    fn restart_cancel_maps_to_cancelled() {
        let fake = FakeRunner::failing("execution error: User canceled. (-128)");
        let admin = MacDriverAdmin::with_runner(&fake);
        assert_eq!(admin.restart_audio_service(), AdminOutcome::Cancelled);
    }
}
