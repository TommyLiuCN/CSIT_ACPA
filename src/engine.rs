//! engine.rs — CSIT_ACPA 自动输入引擎(Rust 重构版)
//!
//! 对应 Python 版 core_logic_v7:
//! - user32.SendInput + KEYEVENTF_UNICODE 逐字符注入(绕过键盘布局与 IME)
//! - 代理对支持: ord>0xFFFF 的字符(Emoji/生僻字)按 UTF-16 拆为两个 wScan 依次注入
//! - 中止机制: 会话代号(GEN) + Condvar, F9 递增代号并立即唤醒 worker(安全审计 F5 重设计)
//! - BUSY 用 AtomicBool::swap 在调用线程同步判忙(等价 Python 的 try-acquire 修复)

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use arboard::Clipboard;
use windows::Win32::Foundation::GetLastError;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, VIRTUAL_KEY,
};

/// 每字符输入后的默认间隔(秒)
pub const DEFAULT_SPEED: f32 = 0.05;

const VK_RETURN: u16 = 0x0D;
const VK_TAB: u16 = 0x09;
const ERROR_ACCESS_DENIED: u32 = 5;

// ── 结果与事件 ────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypingResult {
    Success,
    EmptyClipboard,
    Aborted,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartOutcome {
    Started,
    Busy,
}

pub enum EngineEvent {
    Started,
    Log(String),
    /// 输入进度: 已输入字符数 / 总字符数
    Progress {
        done: usize,
        total: usize,
    },
    Done(TypingResult),
}

/// worker → GUI 的通知通道; 每次发送后触发一次 GUI 重绘
#[derive(Clone)]
pub struct Notifier {
    tx: Sender<EngineEvent>,
    repaint: Arc<dyn Fn() + Send + Sync>,
}

impl Notifier {
    pub fn new(tx: Sender<EngineEvent>, repaint: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { tx, repaint }
    }

    fn started(&self) {
        let _ = self.tx.send(EngineEvent::Started);
        (self.repaint)();
    }

    fn log(&self, msg: impl Into<String>) {
        let _ = self.tx.send(EngineEvent::Log(msg.into()));
        (self.repaint)();
    }

    fn progress(&self, done: usize, total: usize) {
        let _ = self.tx.send(EngineEvent::Progress { done, total });
        (self.repaint)();
    }

    fn done(&self, result: TypingResult) {
        let _ = self.tx.send(EngineEvent::Done(result));
        (self.repaint)();
    }
}

// ── 并发控制: 会话代号 + 可立即唤醒的中止机制 ───────────────
//
// 设计(安全审计 F5 修复): 中止信号采用"会话代号(GEN)"而非可清除的布尔标志。
// - 每次 start_typing 取一个新代号, worker 全程持有自己的代号;
// - abort_typing 只递增代号, 从不清除任何状态;
// - "被中止" = 当前代号 != 自己的代号。
// 因此任意线程在任意时刻调用 abort_typing 都必然被 worker 感知, 不存在
// "清除历史信号 vs 新会话取号"交错导致的丢失中止窗口; 上一次会话的 F9
// 残留也不会误伤新会话(新代号天然隔离), 亦无需在 start 时清除历史信号。

static BUSY: AtomicBool = AtomicBool::new(false);
static GEN: AtomicU64 = AtomicU64::new(0);
static SLEEP_LOCK: Mutex<()> = Mutex::new(());
static ABORT_CV: Condvar = Condvar::new();

/// 断点续打状态: (归一化后的全文, 下一个待打字符的索引)。
/// F9 中止时写入; F8 启动时若剪贴板内容与保存的一致则从该索引继续,
/// 不一致(复制了新内容)或索引越界则清除, 从头开始。
static PAUSED: Mutex<Option<(String, usize)>> = Mutex::new(None);

/// 容忍锁中毒的加锁(安全审计 F2 修复): 本锁只耦合"代号检查"与"CV 等待"两段,
/// 不保护需要回滚的不变量, 中毒后直接复用内部数据是安全的, 无需让 panic 扩散。
fn lock_sleep() -> MutexGuard<'static, ()> {
    SLEEP_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 与 lock_sleep 同理(安全审计 F2): 断点状态无不变量需要回滚, 容忍锁中毒
fn lock_paused() -> MutexGuard<'static, Option<(String, usize)>> {
    PAUSED.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn abort_typing() {
    // 持锁递增代号, 与 sleep_interruptible 的"检查→等待"段互斥, 消除丢失唤醒窗口
    let _guard = lock_sleep();
    GEN.fetch_add(1, Ordering::SeqCst);
    ABORT_CV.notify_all();
}

/// 被中止 = 会话代号已变化(收到 F9, 或有更新的会话启动)
#[inline]
fn aborted(my_gen: u64) -> bool {
    GEN.load(Ordering::SeqCst) != my_gen
}

/// 可中止睡眠: 被中止返回 false, 正常走完返回 true
fn sleep_interruptible(dur: Duration, my_gen: u64) -> bool {
    let deadline = Instant::now() + dur;
    let mut guard = lock_sleep();
    loop {
        if aborted(my_gen) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let (g, _) = ABORT_CV
            .wait_timeout(guard, deadline - now)
            .unwrap_or_else(|e| e.into_inner()); // 安全审计 F2: 容忍锁中毒
        guard = g;
    }
}

// ── SendInput 注入 ────────────────────────────────────────

fn ev_unicode(scan: u16, keyup: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: scan,
                dwFlags: if keyup {
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                } else {
                    KEYEVENTF_UNICODE
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn ev_vk(vk: u16, keyup: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: if keyup {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    let n = inputs.len() as u32;
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != n {
        let code = unsafe { GetLastError() }.0;
        // 被 UIPI 拦截等场景 sent != n 但 GetLastError 为 0, 兜底按 ACCESS_DENIED 报告
        let code = if code == 0 { ERROR_ACCESS_DENIED } else { code };
        return Err(format!(
            "SendInput failed: sent {sent}/{n}, WinError {code}"
        ));
    }
    Ok(())
}

/// 注入单个 Unicode 字符(绕过布局与 IME), 支持代理对
fn type_unicode(ch: char) -> Result<(), String> {
    let code = ch as u32;
    if code <= 0xFFFF {
        send_inputs(&[
            ev_unicode(code as u16, false),
            ev_unicode(code as u16, true),
        ])
    } else {
        // 补充平面字符 → UTF-16 代理对, 依次注入两个 wScan
        let mut units = [0u16; 2];
        let pair = ch.encode_utf16(&mut units);
        let mut inputs = Vec::with_capacity(4);
        for &u in pair.iter() {
            inputs.push(ev_unicode(u, false));
            inputs.push(ev_unicode(u, true));
        }
        send_inputs(&inputs)
    }
}

fn press_vk(vk: u16) -> Result<(), String> {
    send_inputs(&[ev_vk(vk, false), ev_vk(vk, true)])
}

// ── 核心输入流程 ──────────────────────────────────────────

fn perform_typing(speed: f32, my_gen: u64, notify: &Notifier) -> TypingResult {
    // 读取剪贴板; Windows 上空剪贴板常表现为 ContentNotText, 同样按"空"处理
    let text = match Clipboard::new() {
        Ok(mut clip) => match clip.get_text() {
            Ok(t) if t.is_empty() => {
                notify.log("Clipboard is empty");
                return TypingResult::EmptyClipboard;
            }
            Ok(t) => t,
            Err(arboard::Error::ContentNotAvailable) => {
                notify.log("Clipboard is empty");
                return TypingResult::EmptyClipboard;
            }
            Err(e) => {
                notify.log(format!("Failed to read clipboard: {e}"));
                return TypingResult::Error;
            }
        },
        Err(e) => {
            notify.log(format!("Failed to read clipboard: {e}"));
            return TypingResult::Error;
        }
    };

    // 统一换行符
    let content = text.replace("\r\n", "\n").replace('\r', "\n");
    // 独立的字符表: 中止时要把 content 移入 PAUSED, 不能迭代借用它的迭代器
    let chars: Vec<char> = content.chars().collect();
    let total = chars.len();

    // 断点续打: 剪贴板内容与上次中止时保存的一致 → 从断点索引继续;
    // 不一致(复制了新内容)或断点已越界(上次停在末尾) → 清掉旧断点从头开始
    let start_idx = {
        let mut paused = lock_paused();
        match paused.as_ref() {
            Some((saved, idx)) if *saved == content && *idx < total => {
                notify.log(format!("Resuming at character {}/{}", idx + 1, total));
                *idx
            }
            _ => {
                *paused = None;
                notify.log(format!("Starting: {total} characters"));
                0
            }
        }
    };
    notify.progress(start_idx, total);

    let mut had_error = false;
    for (i, &ch) in chars.iter().enumerate().skip(start_idx) {
        if aborted(my_gen) {
            *lock_paused() = Some((content, i));
            notify.log(format!(
                "Stop requested at {i}/{total}. Press F8 to resume."
            ));
            return TypingResult::Aborted;
        }

        let sent = match ch {
            '\n' => press_vk(VK_RETURN),
            '\t' => press_vk(VK_TAB),
            _ => type_unicode(ch),
        };
        if let Err(e) = sent {
            // 安全审计 F3 修复: 只记码点不回显字符 —— UIPI 全拦截场景下若回显原字符,
            // 日志面板会按序展示完整剪贴板明文(剪贴板可能刚复制过密码)
            notify.log(format!("Failed to type U+{:04X}: {e}", ch as u32));
            had_error = true; // 不中断 — 能输多少输多少
        }
        notify.progress(i + 1, total);

        if !sleep_interruptible(Duration::from_secs_f32(speed.max(0.0)), my_gen) {
            *lock_paused() = Some((content, i + 1));
            notify.log(format!(
                "Stop requested at {}/{total}. Press F8 to resume.",
                i + 1
            ));
            return TypingResult::Aborted;
        }
    }

    // 完整打完: 断点失效, 下次 F8 从头开始
    *lock_paused() = None;

    if had_error {
        TypingResult::Error
    } else {
        notify.log("Typing completed");
        TypingResult::Success
    }
}

// ── 公共 API ──────────────────────────────────────────────

/// 在后台工作线程中执行输入; 热键回调应调用本函数并立即返回。
///
/// 返回 Started 表示已启动; 若已有输入在进行则返回 Busy(由调用方决定如何展示)。
pub fn start_typing(speed: f32, notify: Notifier) -> StartOutcome {
    // 同步判忙: 若已被占用直接报告 Busy, 不创建线程, 消除 BUSY 时的状态闪烁竞态
    if BUSY.swap(true, Ordering::SeqCst) {
        return StartOutcome::Busy;
    }

    // 与 abort_typing 共用互斥锁, 将会话取号和 F9 串行化。
    // 否则 F9 若恰好插在 BUSY.swap 与取号之间, 可能被随后启动的新会话越过。
    let my_gen = {
        let _guard = lock_sleep();
        GEN.fetch_add(1, Ordering::SeqCst) + 1
    };

    // 先排队 Started, 再启动 worker, 避免极短任务(如空剪贴板)的 Done
    // 与 Started 来自不同线程而发生状态乱序。
    notify.started();
    let worker_notify = notify.clone();
    let spawned = thread::Builder::new()
        .name("typing-worker".into())
        .spawn(move || {
            // 安全审计 F1 修复: perform_typing panic 时也必须恢复 BUSY,
            // 否则 BUSY 永久为 true, 此后 F8 一律返回 Busy, 只能重启进程
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                perform_typing(speed, my_gen, &worker_notify)
            }))
            .unwrap_or_else(|_| {
                worker_notify.log("Typing worker exited unexpectedly");
                TypingResult::Error
            });
            // 先释放忙标志再通知 GUI(等价 Python 先 release 锁再 on_done)
            BUSY.store(false, Ordering::SeqCst);
            worker_notify.done(result);
        });

    if spawned.is_err() {
        BUSY.store(false, Ordering::SeqCst);
        notify.log("Failed to create typing worker");
        notify.done(TypingResult::Error);
    }

    StartOutcome::Started
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 全局 GEN/Condvar 只有一份, 多个测试并行会互相触发中止, 用互斥锁强制串行
    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    /// 代号/中止/睡眠机制全量验证。
    ///
    /// 注意: 刻意不触碰 start_typing/perform_typing —— 那会读取真实剪贴板并
    /// 向当前焦点窗口注入按键, 在开发机上运行 cargo test 是危险的。
    #[test]
    fn generation_abort_and_sleep_mechanics() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // 1) 未中止时, 短睡眠正常走完返回 true
        let gen = GEN.load(Ordering::SeqCst);
        assert!(sleep_interruptible(Duration::from_millis(20), gen));

        // 2) 已被中止的代号, 立即返回 false
        abort_typing(); // GEN + 1
        assert!(aborted(gen));
        assert!(!sleep_interruptible(Duration::from_secs(30), gen));

        // 3) 新会话取号后不被历史中止信号误伤(原 ABORT 布尔设计的残留问题)
        let fresh = GEN.fetch_add(1, Ordering::SeqCst) + 1; // start_typing 的取号方式
        assert!(!aborted(fresh));
        assert!(sleep_interruptible(Duration::from_millis(20), fresh));

        // 4) 睡眠中途被另一线程中止: 立即唤醒并返回 false(验证 Condvar 唤醒链路)
        let t0 = Instant::now();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            abort_typing();
        });
        assert!(!sleep_interruptible(Duration::from_secs(30), fresh));
        assert!(t0.elapsed() < Duration::from_secs(5));
    }

    /// 锁中毒容忍(安全审计 F2 修复): 在持锁状态下制造一次 panic 使 SLEEP_LOCK
    /// 中毒, 之后 lock_sleep 必须仍可正常加锁, 且代号机制继续工作。
    #[test]
    fn poisoned_lock_does_not_break_abort() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // 制造中毒: 子线程持锁 panic
        let _ = thread::Builder::new()
            .spawn(|| {
                let _guard = lock_sleep();
                panic!("poison on purpose");
            })
            .expect("spawn")
            .join();
        // 中毒后 lock_sleep 仍返回守卫(F2: unwrap_or_else(|e| e.into_inner()))
        {
            let _guard = lock_sleep();
        }
        // 代号机制在中毒后照常工作
        let gen = GEN.load(Ordering::SeqCst);
        abort_typing();
        assert!(aborted(gen));
        assert!(sleep_interruptible(Duration::from_millis(20), gen + 1));
    }
}
