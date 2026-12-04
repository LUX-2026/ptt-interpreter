//! diagnostics 脱敏的超长输入线性性能用例（CPU 密集，约数秒，归 slow 档）。

use ptt_core::diagnostics::{redact_line, REDACTED};

#[test]
fn diagnostics_redaction_huge_inputs_linear_and_clean() {
    // regex crate 为有限自动机、线性时间，无灾难性回溯；超长行应快速完成且不残留原值。
    let n = 200_000;
    let unterminated = format!(r#"key="{}"#, "x".repeat(n));
    let out = redact_line(&unterminated);
    assert!(!out.contains("xxxx"), "泄露");
    let sk = format!("sk-{}", "A".repeat(n));
    assert_eq!(redact_line(&sk), REDACTED);
    let many = "key=ab ".repeat(n / 10);
    let out = redact_line(&many);
    assert!(!out.contains("ab "));
    // 病态：长连字符串 + 键名
    let dashes = format!("{}key=zzz", "-".repeat(n));
    assert!(!redact_line(&dashes).contains("zzz"));
    let nested = format!("{}=", "a_".repeat(n));
    // 允许丢弃：测试装配返回值不参与断言
    let _ = redact_line(&nested);
}

#[test]
fn diagnostics_redaction_userinfo_huge_input_linear() {
    let n = 200_000;
    let many = "://".repeat(n);
    assert_eq!(redact_line(&many), many);
    let many_at = "x://a@".repeat(n / 6);
    assert!(!redact_line(&many_at).contains("a@x"));
    let spaced = "http://u p ".repeat(n / 10);
    // 允许丢弃：测试装配返回值不参与断言
    let _ = redact_line(&spaced);
}
