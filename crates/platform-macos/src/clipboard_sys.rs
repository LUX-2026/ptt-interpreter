//! 剪贴板多格式写入（票 15 / C5）：一次清空并写入 HTML / RTFD / Markdown 纯文本。
//!
//! 照抄 Cicada `RichCopy.swift:83-125` 的做法（只读参考，代码跨语言重写）：Markdown 进
//! `public.utf8-plain-text`，HTML 进 `public.html`，再由 AppKit 的 HTML 读取器把同一份 HTML
//! 转成 `NSAttributedString` 并导出平铺 RTFD 进 `com.apple.flat-rtfd`——RTFD 不另做渲染，
//! 不引入第三方依赖。目标应用各取所需：飞书 / Notion / Word 读富文本，聊天 / 代码编辑器读纯文本。
//!
//! 线程：`NSPasteboard` / `NSAttributedString` 在 objc2 绑定里没有 `MainThreadOnly` 约束；
//! 所有 ObjC 对象都在一次调用内创建、使用、释放，不跨线程保存。
#![allow(unsafe_code)]

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AllocAnyThread;
use objc2_app_kit::{
    NSAttributedStringDocumentAttributeKey, NSAttributedStringDocumentFormats,
    NSAttributedStringDocumentReadingOptionKey, NSCharacterEncodingDocumentOption,
    NSDocumentTypeDocumentAttribute, NSDocumentTypeDocumentOption, NSHTMLTextDocumentType,
    NSPasteboard, NSPasteboardTypeHTML, NSPasteboardTypeRTFD, NSPasteboardTypeString,
    NSRTFDTextDocumentType,
};
use objc2_foundation::{NSData, NSDictionary, NSNumber, NSRange, NSString, NSUTF8StringEncoding};
use ptt_platform::{Clipboard, ClipboardFormats, PResult, PlatformError, RichClipboard};
use std::ffi::c_void;
use std::ptr::NonNull;

/// macOS 剪贴板。`name=None` = 系统通用剪贴板；`Some` = 指名片（测试/诊断用，不碰用户剪贴板）。
pub struct MacClipboard {
    name: Option<String>,
}

impl MacClipboard {
    /// 系统通用剪贴板（生产路径）。
    pub fn general() -> Self {
        Self { name: None }
    }

    /// 指名片（同一进程内可读回；测试只写这里，避免覆盖用户剪贴板）。
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
        }
    }

    fn pasteboard(&self) -> Retained<NSPasteboard> {
        match &self.name {
            Some(n) => NSPasteboard::pasteboardWithName(&NSString::from_str(n)),
            None => NSPasteboard::generalPasteboard(),
        }
    }

    /// 测试/诊断：读回三种表示。RTFD 同时给出原始字节与解析回来的纯文本，
    /// 用于证明富文本内容确实来自同一份纪要（RTFD 内部按 RTF 编码，中文不是原样字节）。
    pub fn read_back(&self) -> ClipboardReadBack {
        let pb = self.pasteboard();
        // 常量来自 AppKit 的 extern static；地址由框架保证稳定。
        let (t_html, t_rtfd, t_string) = unsafe {
            (
                NSPasteboardTypeHTML,
                NSPasteboardTypeRTFD,
                NSPasteboardTypeString,
            )
        };
        let rtfd = pb.dataForType(t_rtfd).map(|d| nsdata_bytes(&d));
        ClipboardReadBack {
            html: pb.stringForType(t_html).map(|s| s.to_string()),
            rtfd_text: pb.dataForType(t_rtfd).as_deref().and_then(rtfd_plain_text),
            rtfd,
            text: pb.stringForType(t_string).map(|s| s.to_string()),
        }
    }
}

/// [`MacClipboard::read_back`] 的读回结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardReadBack {
    pub html: Option<String>,
    pub rtfd: Option<Vec<u8>>,
    pub rtfd_text: Option<String>,
    pub text: Option<String>,
}

impl Clipboard for MacClipboard {
    fn write_rich(&self, payload: &RichClipboard) -> PResult<ClipboardFormats> {
        let pb = self.pasteboard();
        pb.clearContents();

        // 常量来自 AppKit 的 extern static；地址由框架保证稳定。
        let (t_string, t_html, t_rtfd) = unsafe {
            (
                NSPasteboardTypeString,
                NSPasteboardTypeHTML,
                NSPasteboardTypeRTFD,
            )
        };
        // 纯文本是兜底；富文本各自独立，RTFD 失败不拖累 HTML/纯文本。
        let text_ok = pb.setString_forType(&NSString::from_str(&payload.text), t_string);
        let html_data = NSString::from_str(&payload.html).dataUsingEncoding(NSUTF8StringEncoding);
        let (html_ok, rtfd_ok) = match html_data {
            Some(data) => {
                let html_ok = pb.setData_forType(Some(&data), t_html);
                let rtfd_ok = attributed_from_html(&data)
                    .and_then(|text| rtfd_data(&text))
                    .is_some_and(|data| pb.setData_forType(Some(&data), t_rtfd));
                (html_ok, rtfd_ok)
            }
            None => (false, false),
        };

        let formats = ClipboardFormats {
            html: html_ok,
            rtfd: rtfd_ok,
            text: text_ok,
        };
        if !formats.any() {
            return Err(PlatformError::Os("clipboard_write_failed".into()));
        }
        Ok(formats)
    }
}

fn as_any<T>(x: &T) -> &AnyObject {
    // 所有 ObjC 对象都可视作 AnyObject
    unsafe { &*(x as *const T as *const AnyObject) }
}

/// UTF-8 HTML → `NSAttributedString`（AppKit 自带 HTML 读取器；不联网、不加载外链图片）。
fn attributed_from_html(data: &NSData) -> Option<Retained<objc2_foundation::NSAttributedString>> {
    let (doc_key, enc_key, html_type) = unsafe {
        (
            NSDocumentTypeDocumentOption,
            NSCharacterEncodingDocumentOption,
            NSHTMLTextDocumentType,
        )
    };
    let options =
        NSDictionary::<NSAttributedStringDocumentReadingOptionKey, AnyObject>::from_slices(
            &[doc_key, enc_key],
            &[
                as_any(html_type),
                as_any(&*NSNumber::new_usize(NSUTF8StringEncoding)),
            ],
        );
    let text = unsafe {
        objc2_foundation::NSAttributedString::initWithData_options_documentAttributes_error(
            objc2_foundation::NSAttributedString::alloc(),
            data,
            &options,
            None,
        )
    };
    text.ok()
}

/// 富文本 → 平铺 RTFD 字节（`com.apple.flat-rtfd`）。
fn rtfd_data(text: &objc2_foundation::NSAttributedString) -> Option<Retained<NSData>> {
    let (attr_key, rtfd_type) =
        unsafe { (NSDocumentTypeDocumentAttribute, NSRTFDTextDocumentType) };
    let options = NSDictionary::<NSAttributedStringDocumentAttributeKey, AnyObject>::from_slices(
        &[attr_key],
        &[as_any(rtfd_type)],
    );
    let range = NSRange::new(0, text.length());
    let data = unsafe { text.dataFromRange_documentAttributes_error(range, &options) };
    data.ok()
}

/// RTFD 字节 → 解析回来的纯文本（读回断言用）。
fn rtfd_plain_text(data: &NSData) -> Option<String> {
    let (doc_key, rtfd_type) = unsafe { (NSDocumentTypeDocumentOption, NSRTFDTextDocumentType) };
    let options =
        NSDictionary::<NSAttributedStringDocumentReadingOptionKey, AnyObject>::from_slices(
            &[doc_key],
            &[as_any(rtfd_type)],
        );
    let text = unsafe {
        objc2_foundation::NSAttributedString::initWithData_options_documentAttributes_error(
            objc2_foundation::NSAttributedString::alloc(),
            data,
            &options,
            None,
        )
    }
    .ok()?;
    Some(text.string().to_string())
}

fn nsdata_bytes(data: &NSData) -> Vec<u8> {
    let len = data.length();
    let mut out = vec![0u8; len];
    if let Some(buf) = NonNull::new(out.as_mut_ptr().cast::<c_void>()) {
        unsafe { data.getBytes_length(buf, len) };
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn payload() -> RichClipboard {
        RichClipboard {
            html: "<html><head><meta charset=\"utf-8\"></head><body>\
<h1>会议纪要</h1>\n<h2>待办</h2>\n<ul>\n<li>☐ 写文档 alpha</li>\n</ul>\n\
</body></html>"
                .into(),
            text: "# 会议纪要\n\n## 待办\n\n- [ ] 写文档 alpha\n".into(),
        }
    }

    #[test]
    fn named_pasteboard_roundtrips_html_rtfd_and_markdown() {
        let cb = MacClipboard::named(format!("ptt-ticket15-{}", std::process::id()));
        let p = payload();
        let formats = cb.write_rich(&p).expect("write named pasteboard");
        assert!(formats.html && formats.rtfd && formats.text, "{formats:?}");

        let back = cb.read_back();
        assert_eq!(back.text.as_deref(), Some(p.text.as_str()));
        assert_eq!(back.html.as_deref(), Some(p.html.as_str()));
        assert!(back.rtfd.as_ref().is_some_and(|b| !b.is_empty()));
        let plain = back.rtfd_text.expect("rtfd parses back");
        assert!(plain.contains("会议纪要"), "{plain:?}");
        assert!(plain.contains("写文档 alpha"), "{plain:?}");
    }

    #[test]
    fn second_write_replaces_previous_content() {
        let cb = MacClipboard::named(format!("ptt-ticket15-replace-{}", std::process::id()));
        let mut first = payload();
        first.text = "第一版".into();
        cb.write_rich(&first).expect("first write");
        let mut second = payload();
        second.text = "第二版".into();
        cb.write_rich(&second).expect("second write");
        assert_eq!(cb.read_back().text.as_deref(), Some("第二版"));
    }
}
