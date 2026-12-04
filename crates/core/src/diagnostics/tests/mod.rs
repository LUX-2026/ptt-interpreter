use super::*;
use crate::Config;
use serde_json::json;

const ASR_TEXT: &str = "我们下周三下午三点和客户讨论报价";
const TR_TEXT: &str = "Let us discuss the quotation with the client on Wednesday";
const API_KEY: &str = "sk-abcdef1234567890ZZZZ";
const BEARER: &str = "tok_live_9f8e7d6c5b4a";

fn assert_clean(out: &str) {
    for bad in [ASR_TEXT, TR_TEXT, API_KEY, BEARER, "abcdef1234567890"] {
        assert!(!out.contains(bad), "泄露 {bad:?} 于 {out:?}");
    }
}

mod redact_basic;
mod redact_url_keys;
