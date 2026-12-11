// 系统翻译 helper（Apple Translation）。规格见 spec/translation-system-mt.md 与 docs/research-notes/系统翻译兜底-2026-11-22.md。
//
// 独立可执行：stdin/stdout 逐行 JSON，单 session 串行。macOS 15–25 只能经隐藏 SwiftUI 宿主
// （离屏 NSWindow + NSHostingView + .translationTask）拿 session；26+ 另有命令式构造器
// `TranslationSession(installedSource:target:)`，本文件在可用时优先使用，宿主路径始终保留。
//
// 隐私：只读 stdin 文本、只写 stdout 译文；stderr 仅在启动失败时一行脱敏信息，不打印文本。

import AppKit
import Foundation
import SwiftUI
import Translation

// ───────────── 超时（spec/translation-system-mt.md §7.1） ─────────────

/// 等隐藏宿主给出 session 的上限；拿不到就按 unavailable 返回，不能永久挂住。
let SESSION_TIMEOUT_SECONDS: Double = 10
/// 触发下载确认后等系统完成的上限（含用户点确认与约 1.2 GB 下载，不能用 10 s 掐断）。
let PREPARE_TIMEOUT_SECONDS: Double = 600

struct SessionTimeout: Error {}
struct OperationTimeout: Error {}

/// 续接只允许一次：超时与真正完成竞速时防止 continuation 被 resume 两次。
final class ResumeGate: @unchecked Sendable {
    private let lock = NSLock()
    private var done = false

    func once(_ body: () -> Void) {
        lock.lock()
        if done {
            lock.unlock()
            return
        }
        done = true
        lock.unlock()
        body()
    }
}

/// 给任意 async 操作加超时；超时抛 `OperationTimeout`（不取消底层系统调用，但调用方不再被挂住）。
func withTimeout<T>(_ seconds: Double, _ op: @escaping () async throws -> T) async throws -> T {
    try await withCheckedThrowingContinuation { (cont: CheckedContinuation<T, Error>) in
        let gate = ResumeGate()
        Task {
            do {
                let value = try await op()
                gate.once { cont.resume(returning: value) }
            } catch {
                gate.once { cont.resume(throwing: error) }
            }
        }
        Task {
            try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
            gate.once { cont.resume(throwing: OperationTimeout()) }
        }
    }
}

// ───────────── JSON I/O ─────────────

let outLock = NSLock()

func emit(_ obj: [String: Any]) {
    guard let data = try? JSONSerialization.data(withJSONObject: obj, options: []),
          var s = String(data: data, encoding: .utf8)
    else { return }
    s += "\n"
    outLock.lock()
    FileHandle.standardOutput.write(s.data(using: .utf8)!)
    outLock.unlock()
}

func emitError(id: Any? = nil, code: String) {
    var o: [String: Any] = ["ok": false, "code": code]
    if let id { o["id"] = id }
    emit(o)
}

// ───────────── 语言码 ─────────────

func lang(_ code: String) -> Locale.Language { Locale.Language(identifier: code) }

func availabilityState(_ s: LanguageAvailability.Status) -> String {
    switch s {
    case .installed: return "installed"
    case .supported: return "supported"
    default: return "unsupported"
    }
}

func queryStatus(src: String, dst: String) async -> String {
    let av = LanguageAvailability()
    let st = await av.status(from: lang(src), to: lang(dst))
    return availabilityState(st)
}

// ───────────── 隐藏 SwiftUI 宿主 ─────────────

@MainActor
final class NativeSessionBroker: ObservableObject {
    @Published var config: TranslationSession.Configuration?
    private var session: TranslationSession?
    private var nextWaiter: UInt64 = 0
    private var waiters: [UInt64: CheckedContinuation<TranslationSession, Error>] = [:]
    /// prepare 等待者（返回是否成功，取消/失败抛错由上层转 outcome）。
    private var prepareResult: ((Bool) -> Void)?

    func setSession(_ s: TranslationSession) {
        session = s
        let ws = waiters
        waiters.removeAll()
        ws.values.forEach { $0.resume(returning: s) }
    }

    /// 等 session；超时抛 `SessionTimeout`（不能无限挂住 helper）。
    func awaitSession(timeoutSeconds: Double = SESSION_TIMEOUT_SECONDS) async throws -> TranslationSession {
        if let s = session { return s }
        let id = nextWaiter
        nextWaiter += 1
        return try await withCheckedThrowingContinuation { (c: CheckedContinuation<TranslationSession, Error>) in
            waiters[id] = c
            Task { @MainActor in
                try? await Task.sleep(nanoseconds: UInt64(timeoutSeconds * 1_000_000_000))
                if let w = self.waiters.removeValue(forKey: id) {
                    w.resume(throwing: SessionTimeout())
                }
            }
        }
    }

    func requestPair(src: String, dst: String) {
        session = nil
        config = TranslationSession.Configuration(
            source: lang(src), target: lang(dst))
    }
}

struct HostView: View {
    @ObservedObject var broker: NativeSessionBroker

    var body: some View {
        Color.clear
            .frame(width: 1, height: 1)
            .translationTask(broker.config) { session in
                await MainActor.run { broker.setSession(session) }
            }
    }
}

@MainActor
final class HiddenHost {
    static let shared = HiddenHost()
    let broker = NativeSessionBroker()
    private var window: NSWindow?

    func ensureWindow() {
        if window != nil { return }
        let w = NSWindow(
            contentRect: NSRect(x: -2000, y: -2000, width: 1, height: 1),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false)
        w.isReleasedWhenClosed = false
        w.alphaValue = 0
        w.contentView = NSHostingView(rootView: HostView(broker: broker))
        w.orderBack(nil)
        window = w
    }

    func session(src: String, dst: String) async throws -> TranslationSession {
        ensureWindow()
        broker.requestPair(src: src, dst: dst)
        return try await broker.awaitSession()
    }
}

// ───────────── 翻译 / 准备 ─────────────

/// 26+ 命令式 session；不可用返回 nil。
@available(macOS 26.0, *)
func imperativeSession(src: String, dst: String) -> TranslationSession? {
    return TranslationSession(installedSource: lang(src), target: lang(dst))
}

func translateWithHost(text: String, src: String, dst: String) async throws -> String {
    let s = try await HiddenHost.shared.session(src: src, dst: dst)
    let resp = try await s.translate(text)
    return resp.targetText
}

func translate(text: String, src: String, dst: String) async throws -> String {
    if #available(macOS 26.0, *), let s = imperativeSession(src: src, dst: dst) {
        let resp = try await s.translate(text)
        return resp.targetText
    }
    return try await translateWithHost(text: text, src: src, dst: dst)
}

/// 触发下载确认。返回 installed / cancelled / unsupported / failed。
func prepare(src: String, dst: String) async -> (String, String) {
    let before = await queryStatus(src: src, dst: dst)
    if before == "unsupported" { return ("unsupported", before) }
    if before == "installed" { return ("installed", before) }
    do {
        let s = try await HiddenHost.shared.session(src: src, dst: dst)
        try await withTimeout(PREPARE_TIMEOUT_SECONDS) {
            try await s.prepareTranslation()
        }
        let after = await queryStatus(src: src, dst: dst)
        if after == "installed" { return ("installed", after) }
        return ("cancelled", after)
    } catch is SessionTimeout {
        return ("failed", await queryStatus(src: src, dst: dst))
    } catch is OperationTimeout {
        return ("failed", await queryStatus(src: src, dst: dst))
    } catch is CancellationError {
        return ("cancelled", await queryStatus(src: src, dst: dst))
    } catch {
        let after = await queryStatus(src: src, dst: dst)
        return (after == "installed" ? "installed" : "failed", after)
    }
}

// ───────────── 请求分发 ─────────────

func handle(_ obj: [String: Any]) async {
    let op = obj["op"] as? String ?? ""
    let src = obj["src"] as? String ?? ""
    let dst = obj["dst"] as? String ?? ""
    switch op {
    case "status":
        let st = await queryStatus(src: src, dst: dst)
        emit(["ok": true, "state": st, "src": src, "dst": dst])
    case "prepare":
        let (outcome, state) = await prepare(src: src, dst: dst)
        emit(["ok": true, "outcome": outcome, "state": state, "src": src, "dst": dst])
    case "translate":
        let id = obj["id"]
        let text = obj["text"] as? String ?? ""
        do {
            let t = try await translate(text: text, src: src, dst: dst)
            emit(["ok": true, "id": id ?? 0, "text": t])
        } catch {
            // 语言包状态决定错误分类；其余按 unavailable。
            let st = await queryStatus(src: src, dst: dst)
            if st == "supported" { emitError(id: id, code: "not_installed") }
            else if st == "unsupported" { emitError(id: id, code: "unsupported") }
            else { emitError(id: id, code: "unavailable") }
        }
    case "quit":
        exit(0)
    default:
        emitError(code: "unavailable")
    }
}

// ───────────── 进程入口 ─────────────

@MainActor
func startApplication() {
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    HiddenHost.shared.ensureWindow()
    // 允许接收翻译下载确认窗口（系统 sheet）而不抢焦点。
    app.finishLaunching()

    DispatchQueue.global(qos: .userInitiated).async {
        while let line = readLine(strippingNewline: true) {
            guard let data = line.data(using: .utf8),
                  let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
            else { continue }
            // 单 session 串行：等这一条处理完再读下一条。
            let done = DispatchSemaphore(value: 0)
            Task {
                await handle(obj)
                done.signal()
            }
            done.wait()
        }
        exit(0)
    }
    app.run()
}

MainActor.assumeIsolated { startApplication() }
