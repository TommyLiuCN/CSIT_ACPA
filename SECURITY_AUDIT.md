# CSIT_ACPA-RS v7.0.0 安全审计报告

> 本报告记录 2026-08-30 的源码快照。复核发现，F3 修复中逐字符写入的 Unicode 码点仍可还原文本，第六节对此的结论有误。当前实现已移除失败字符的码点，并调整了会话、断点和焦点处理。现行使用说明见 [README](README.md)。

| 项目 | 内容 |
|------|------|
| 审计对象 | `D:\Project\RustProject\csit-acpa`(Rust 重构版剪贴板自动打字工具) |
| 审计日期 | 2026-08-30 |
| 审计范围 | `src/main.rs`(50 行)、`src/engine.rs`(277 行)、`src/gui.rs`(599 行)、`Cargo.toml`、`Cargo.lock`(459 个依赖包) |
| 审计方式 | 全量人工通读 + panic 路径排查 + 并发时序分析 + 依赖漏洞比对(cargo audit / RUSTSEC) |
| 整体结论 | **未发现内存安全漏洞、远程攻击面或注入类漏洞**;发现 4 项 P2(健壮性/隐私/可用性)与 3 项 P3(设计脆弱性)问题,详见下文。**F1–F7 已于 2026-08-30 全部修复并通过验证,见第六节** |

---

## 一、发现汇总

| 编号 | 等级 | 类型 | 位置 | 概述 |
|------|------|------|------|------|
| F1 | P2 | 可用性 · 健壮性 | [engine.rs:260-273](src/engine.rs) | worker 线程一旦 panic,`BUSY` 标志永久卡死,此后 F8 永远返回 Busy,直至重启进程 |
| F2 | P2 | 健壮性 | [engine.rs:83](src/engine.rs)、[96](src/engine.rs)、[105](src/engine.rs) | 全局互斥锁中毒后 `.unwrap()` 级联 panic:F9 处理路径(`abort_typing`)在 GUI 主线程上 panic 会导致整个应用退出 |
| F3 | P2 | 隐私 · 信息泄漏 | [engine.rs:227](src/engine.rs) | 剪贴板内容为密码等敏感信息、且注入被系统全部拦截(如对管理员窗口/UIAC 桌面)时,**完整明文会被逐字符写进日志面板** |
| F4 | P2 | 可用性 | [gui.rs:121](src/gui.rs) + [main.rs:8](src/main.rs) | 热键管理器创建失败时 `expect` 直接 panic;release 构建无控制台,表现为应用**静默启动失败**,无任何提示 |
| F5 | P3 | 并发脆弱性 | [engine.rs:256-257](src/engine.rs) | `ABORT` 清除依赖"F8/F9 均在 GUI 主线程串行处理"这一偶然不变量;注释声称"无竞态"过度声明,新增 abort 调用方即引入丢失中止窗口 |
| F6 | P3 | 设计固有风险 | 整体设计 | 剪贴板内容经键盘事件流注入焦点窗口:焦点在终端时会被当作命令执行;内容流经键盘事件流可被同机键盘记录器捕获;无确认机制 |
| F7 | P3 | 资源(良性) | [gui.rs:136-162](src/gui.rs) | 热键监听线程在 GUI 退出后仍阻塞在全局事件接收器上,需等到下一个热键事件才退出;进程退出时随之销毁,实际无害 |

> 定级说明:计划阶段曾将 F1/F2 初判为 P1,复核后下调为 P2——当前代码中 worker 循环与锁临界区**不存在可实际触发的 panic 源**(详见各条目的"现实触发条件")。两条缺陷属于**防御性缺失**:未来任何一处改动引入 panic 时,后果将放大为"核心功能永久失效"或"整进程崩溃"。

---

## 二、详细分析

### F1 · worker panic 导致 BUSY 永久卡死(P2)

**位置**:[engine.rs:260-273](src/engine.rs)

```rust
let spawned = thread::Builder::new()
    .name("typing-worker".into())
    .spawn(move || {
        let result = perform_typing(speed, &worker_notify);
        BUSY.store(false, Ordering::SeqCst);   // ← perform_typing panic 时不会执行
        worker_notify.done(result);
    });
```

**描述**:`BUSY.store(false)` 位于 `perform_typing` 之后、同一线程内。若 `perform_typing` 发生 panic,该行不会执行,静态的 `BUSY: AtomicBool` 永远保持 `true`。此后每次按 F8,`start_typing` 中的 `BUSY.swap(true)`([engine.rs:252](src/engine.rs))都返回 `true`,直接进入 `StartOutcome::Busy` 分支——**应用核心功能永久失效,只能重启进程恢复**。不存在 panic 兜底(无 `catch_unwind`、无 scopeguard)。

**现实触发条件**:当前 `perform_typing` 的调用链(剪贴板读取、`SendInput` 注入、可中断睡眠、`mpsc` 发送)均为不 panic 的 `Result`/原子操作路径,今日无可达 panic 源——但该保证完全依赖"实现细节永不引入 panic"。任何后续修改(如新增日志格式化、索引操作、第三方 API 换用)都可能引入触发点。

**影响**:单次 panic → 功能级永久拒绝服务(自伤型 DoS),且用户看到的状态是误导性的 `BUSY`。

**修复建议**(catch_unwind + 恢复 BUSY):

```rust
let worker_notify = notify.clone();
let spawned = thread::Builder::new()
    .name("typing-worker".into())
    .spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            perform_typing(speed, &worker_notify)
        }))
        .unwrap_or_else(|_| {
            worker_notify.log("输入线程异常退出");
            TypingResult::Error
        });
        BUSY.store(false, Ordering::SeqCst);
        worker_notify.done(result);
    });
```

### F2 · 锁中毒级联 unwrap panic(P2)

**位置**:[engine.rs:83](src/engine.rs)(`abort_typing`)、[engine.rs:96](src/engine.rs)(`sleep_interruptible`)、[engine.rs:105](src/engine.rs)(`wait_timeout`)

```rust
let _guard = SLEEP_LOCK.lock().unwrap();                    // L83
let mut guard = SLEEP_LOCK.lock().unwrap();                 // L96
let (g, _) = ABORT_CV.wait_timeout(guard, deadline - now).unwrap(); // L105
```

**描述**:三处均对全局 `SLEEP_LOCK: Mutex<()>` 使用 `unwrap()`。Rust 的 `Mutex` 一旦在某线程持锁期间 panic 即永久中毒,此后所有 `lock().unwrap()` 都会 panic。关键在于调用方分布:`abort_typing()` 由 **GUI 主线程**在 F9 事件处理中调用([gui.rs:466](src/gui.rs)),也在 `main` 退出路径调用([main.rs:48](src/main.rs))。因此一旦锁中毒,用户按 F9 会把 panic 抛进 egui 主循环——**整个应用崩溃退出**,而不是仅中止输入。

**现实触发条件**:当前两个临界区(设置 ABORT 标志 / 睡眠等待循环)不含任何可 panic 的代码,中毒源在今日代码中不可达。与 F1 相同,属于"一处引入、全链放大"的脆弱模式。

**影响**:中毒后,F9(中止)、F8(启动后的睡眠)、应用退出兜底三条路径全部转为进程崩溃。

**修复建议**(容忍中毒的锁访问;本工具的锁只保护一个 `AtomicBool` 写入,丢弃 PoisonError 是安全的):

```rust
fn lock_sleep() -> std::sync::MutexGuard<'static, ()> {
    SLEEP_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}
```

三处 `unwrap()` 均替换为 `lock_sleep()` / 对 `wait_timeout` 同样 `unwrap_or_else(|e| e.into_inner())`。

### F3 · 注入失败时把剪贴板明文逐字符写入日志(P2,隐私)

**位置**:[engine.rs:226-229](src/engine.rs)

```rust
if let Err(e) = sent {
    notify.log(format!("字符 {ch:?} 输入失败: {e}"));   // ← 回显原始字符
    had_error = true;
}
```

**描述**:单字符注入失败时,失败字符的原始内容被写入日志。单看一行影响有限,但失败往往成批发生:代码自身注释的场景——目标窗口受 **UIPI(用户界面特权隔离)** 保护(管理员权限窗口、UAC 安全桌面)时,`send_inputs` 对**每一个**字符都失败([engine.rs:155-157](src/engine.rs) 的 ACCESS_DENIED 兜底正是为它准备的)。此时日志面板按顺序累积 N 行"字符 'X' 输入失败"——**等于把剪贴板完整明文按序展示在日志里**。

**触发场景(现实可复现)**:用户复制了密码/令牌 → 点进一个管理员权限窗口或 UAC 弹窗前误按 F8 → 全部字符注入失败 → 状态栏提示 `ERROR · Check log for details`([gui.rs:224](src/gui.rs)),用户打开日志,密码完整可见。屏幕共享、录屏、旁边站人等场景即构成实际泄漏。日志仅存于内存(不落盘),但 `MAX_LOG_LINES = 1000` 意味着 1000 字符以内的明文会一直驻留显示,直到手动 Clear Log。

**影响**:敏感凭据在本机界面上的非预期展示。定性为信息泄漏(本地、显示层面)。

**修复建议**(只记码点,不回显字形;控制字符本就无泄漏,统一处理最简单):

```rust
notify.log(format!("字符 U+{:04X} 输入失败: {e}", ch as u32));
```

若希望保留可读性,可仅对"敏感会话"降级,或对码点做 `char::from_u32` 恢复但默认折叠为 `U+XXXX`。

### F4 · 热键管理器创建失败 → 静默启动失败(P2,可用性)

**位置**:[gui.rs:121](src/gui.rs),配合 [main.rs:8](src/main.rs)

```rust
let hotkey_manager = GlobalHotKeyManager::new().expect("初始化全局热键管理器失败");
```

**描述**:`expect` 使 `App::new` 在管理器创建失败时 panic。而 release 构建启用了 `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`([main.rs:8](src/main.rs))——**没有控制台**,panic 信息无处显示。用户视角:双击 exe,窗口一闪而过或根本没有窗口,无任何错误线索。对比之下,同函数中 `register()` 失败([gui.rs:124-129](src/gui.rs))处理得很好(降级为警告日志),唯独创建这一步是硬 panic。

**现实触发条件**:`GlobalHotKeyManager::new()` 在 Windows 上要注册窗口类并创建消息窗口,在异常会话(受限沙箱、某些远程桌面/服务会话)、窗口类注册异常或系统资源耗尽时可能失败。概率低但非零,且后果是无声失败。

**影响**:可用性——应用完全无法启动且不可诊断。

**修复建议**(降级为"无热键模式",复用现有警告通道):

```rust
let hotkey_manager = match GlobalHotKeyManager::new() {
    Ok(m) => Some(m),
    Err(e) => {
        welcome.push(format!("[错误] 全局热键初始化失败: {e},F8/F9 将不可用"));
        None
    }
};
// App 字段改为 Option<GlobalHotKeyManager>;注册逻辑仅在 Some 时执行
```

### F5 · ABORT 清除依赖偶然不变量,注释过度声明(P3)

**位置**:[engine.rs:256-257](src/engine.rs)

```rust
// 已获忙标志, 立即同步清除历史中止信号(无竞态), 避免上次 F9 残留导致首字符即中止
ABORT.store(false, Ordering::SeqCst);
```

**描述**:注释声称"(无竞态)"。实际上存在一个理论窗口:`BUSY.swap(true)` 之后、`ABORT.store(false)` 之前,若有其他线程调用 `abort_typing()`,该次 F9 会被无痕吞掉。今日代码**恰好安全**,原因不是这段代码本身,而是一个隐含不变量:**所有 `abort_typing()` 调用都发生在 GUI 主线程,且 F8/F9 事件在同一主线程串行处理**([gui.rs:463-470](src/gui.rs))——F9 事件必然在 F8 事件的 `on_start()` 完整返回之后才被处理,窗口不可达。注释把这个"由调用方拓扑保证的安全性"说成了本地无竞态,属于过度声明;未来任何一处从其他线程调用 `abort_typing()`(例如增加托盘菜单、第二实例消息)都会把窗口变成真实漏洞。

**影响**:当前无实际影响;属"防回归"设计脆弱性。

**修复建议**(任选其一):
1. **文档化不变量**:把注释改为"`abort_typing` 仅允许在 GUI 主线程调用(与 start 串行),否则此处存在丢失中止窗口",并加 `debug_assert!(std::thread::current().id() == gui_thread_id)` 兜底;
2. **代际令牌**:`static GEN: AtomicU64`,start 时 `GEN.fetch_add(1, SeqCst)` 并把当前代传给 worker,`abort_typing` 递增代;`aborted()` 比较代号是否匹配——彻底消除窗口。

### F6 · 设计固有风险(建议文档声明,P3)

非代码缺陷,属工具用途的固有属性,建议在 README"已知限制"中向用户明示:

1. **剪贴板 → 焦点窗口的命令执行风险**:F8 把剪贴板内容逐字符注入当前焦点窗口。若焦点在终端/PowerShell,注入的每一行都会被当作命令**立即执行**(换行注入的是真实 Enter,[engine.rs:222](src/engine.rs))。复制了含 `\n` 的文本后误触 F8 是最容易踩中的误操作场景。
2. **键盘事件流可被监听**:`SendInput` 注入的内容出现在系统键盘事件流中,同机运行的键盘记录器可完整捕获。复制密码后使用本工具,等价于"手敲了一遍密码"。
3. **剪贴板替换攻击**:工具无条件信任剪贴板当前内容,任何能改写剪贴板的本地程序都可以借此把任意文本注入用户下一个焦点输入框。这是"自动打字"类工具的共性风险。
4. **已正确缓解的一项**:对管理员权限目标窗口,注入被 UIPI 拦截且 [engine.rs:155-157](src/engine.rs) 会正确报告 ACCESS_DENIED,不会半途混入部分字符——该场景的行为是安全的。

### F7 · 热键监听线程晚退出(良性,P3)

**位置**:[gui.rs:136-162](src/gui.rs)

监听线程阻塞在 `GlobalHotKeyEvent::receiver().recv()`(global-hotkey crate 的**全局**静态接收器)上。GUI 退出、`App` drop、热键注销后,线程并不立即退出——要等**下一个**热键事件到来、`hotkey_tx.send()` 失败时才 break。若此后再无热键事件,线程将一直阻塞至进程退出。由于进程退出会回收线程、线程不持有需清理的资源,定性为良性;仅在线程模型上不够整洁。可选优化:GUI drop 前 drop 掉 `_hotkey_manager` 的同时向线程发送一次性退出信号,或接受现状并在注释中说明。

---

## 三、已验证安全的方面(负面清单)

以下常见漏洞类别经核查**不适用**或**已正确处理**,列出以证明覆盖度:

| 类别 | 核查结论 |
|------|----------|
| 内存安全(unsafe) | 全项目仅一处 unsafe:`SendInput` 调用([engine.rs:152](src/engine.rs)),指针来自栈上切片、长度与 `size_of::<INPUT>` 正确匹配;无裸指针运算、无 `transmute`、无 FFI 缓冲区歧义 |
| `GetLastError` 模式 | [engine.rs:154-157](src/engine.rs) 在检查返回值后立即取 `GetLastError`,中间无其他 Win32 调用污染 last error;`sent != n` 且 error=0 时兜底 ACCESS_DENIED,处理正确 |
| panic 路径全集 | `grep` 全量核查:显式 panic 点仅 4 处(F2×3 + F4×1);`Instant` 运算有 `now >= deadline` 前置保护([engine.rs:102](src/engine.rs)),`deadline - now` 不会下溢;`Duration::from_secs_f32(speed.max(0.0))` 对 NaN 安全(Rust `f32::max` 语义:一侧为 NaN 时返回另一侧),speed 被滑块限定在 0.01~0.3([gui.rs:338](src/gui.rs)) |
| 输入验证 / 注入 | 无 SQL、无 shell、无路径拼接、无 HTML/模板渲染;唯一"输入"是剪贴板文本,其用途就是原样注入(工具本体功能),不构成注入漏洞面 |
| 网络与远程攻击面 | 无任何网络依赖与监听;459 个依赖全部来自 crates.io 官方 registry,无 git/路径源依赖,无 `build.rs` |
| 文件系统 | 仅只读 `include_bytes!` 内嵌图标([main.rs:18](src/main.rs))与只读加载 `C:\Windows\Fonts` 系统字体([gui.rs:571-597](src/gui.rs));无任何写入;字体目录需管理员权限才能篡改,不在威胁模型内 |
| 剪贴板一致性 | 剪贴板在会话开始一次性快照读取([engine.rs:188-208](src/engine.rs)),无读取-重读 TOCTOU;空剪贴板与 `ContentNotAvailable` 均正确归类为 EMPTY |
| 信息驻留 | 日志上限 1000 行自动裁剪([gui.rs:207-209](src/gui.rs));日志不记录剪贴板正文(仅字符数,[engine.rs:212](src/engine.rs)),唯一例外是 F3 的失败字符回显 |
| 线程安全 | `request_repaint` 为 egui 官方线程安全 API;`BUSY`/`ABORT` 均为 `SeqCst` 原子量;worker→GUI 经 `mpsc` 转发,无共享可变状态;`Condvar::wait_timeout` 持锁等待期间正确释放互斥锁,无死锁路径 |
| 线程启动失败 | `thread::Builder::spawn` 失败有显式回滚 `BUSY` 并回报 Error([engine.rs:269-273](src/engine.rs)),处理正确 |
| 热键注册失败 | `register` 失败降级为警告并继续运行([gui.rs:124-129](src/gui.rs)),仅管理器创建(F4)是例外 |

---

## 四、依赖审计

**静态版本核查**(审计时 Cargo.lock 快照):核心直接依赖 `chrono 0.4.45`、`image 0.25.10`(仅启用 `ico` feature,解码面极小)、`arboard 3.6.1`、`global-hotkey 0.5.5`、`eframe/egui 0.28.1`、`windows 0.58.0` 均为各条线较新版本,初步比对未命中已知 RUSTSEC 公告。锁文件中出现的 `rustix 0.37/0.38`、`smithay-client-toolkit 0.18/0.20` 等 Linux 传递依赖不影响本工具的唯一发布目标(Windows)。

**cargo audit 权威扫描**(RustSec 数据库 1226 条公告,覆盖 460 个锁定依赖,2026-08-30):

- **漏洞(vulnerabilities):0 个**。手工核对的 2026 年新公告(`bytes` CVE-2026-25541、`memmap2` 指针偏移、`quick-xml` O(N²) DoS)锁内版本均已在修复线上,与扫描结果一致。
- **警告(warnings):4 条,均为"停止维护"(unmaintained),不含已知漏洞**:

| Crate | 版本 | 公告 | 在本项目中的可达性 |
|-------|------|------|--------------------|
| `ttf-parser` | 0.25.1 | RUSTSEC-2026-0192 | 经 `ab_glyph` 用于 egui 字体渲染,Windows 可达 |
| `instant` | 0.1.13 | RUSTSEC-2024-0384 | 经 `indexmap`/`fastrand`/`event-listener-strategy`(eframe 事件链)引入 |
| `derivative` | 2.2.0 | RUSTSEC-2024-0388 | 过程宏,仅编译期使用 |
| `paste` | 1.0.15 | RUSTSEC-2024-0436 | 过程宏,仅编译期使用 |

unmaintained 警告的含义是"上游不再维护、未来出问题不会有补丁",**不是当前存在漏洞**;对本工具这种无网络输入的本地应用,实际风险接近零。无需为此改动依赖;待 eframe/winit 上游升级时这些包会自然更换。

---

## 五、审计方法与局限

- **方法**:全量人工通读(约 930 行)+ panic 路径机械排查(`unwrap/expect/panic/索引/切片`)+ 并发时序推演(F8/F9/worker 三方交错)+ 依赖源与版本比对 + cargo audit。
- **局限**:未做动态测试(模糊测试/运行时插桩);威胁模型假设攻击者不持有本机管理员权限;未审计 eframe/egui/global-hotkey/arboard 等**依赖内部**的实现缺陷(以 cargo audit 覆盖已知项,未知项不在范围内)。
- **优先修复顺序建议**:F3(一行改动,消除隐私泄漏)→ F1+F2(同一主题:panic 兜底与容忍中毒)→ F4(降级处理)→ F5(改注释/断言即可)→ F6(README 补充说明)。

---

## 六、修复记录与验证(2026-08-30)

全部 7 项发现已修复(源码改动仅涉及 `src/engine.rs`、`src/gui.rs`、`README.md`):

| 编号 | 修复方式 | 修复位置 |
|------|----------|----------|
| F1 | worker 以 `catch_unwind(AssertUnwindSafe)` 包裹 `perform_typing`,panic 时回报"输入线程异常退出"+ `Error`,**任何路径都保证恢复 `BUSY`** | [engine.rs:286-295](src/engine.rs) |
| F2 | 新增 `lock_sleep()`(`unwrap_or_else(\|e\| e.into_inner())`)容忍锁中毒,替换全部 3 处 `lock().unwrap()`/`wait_timeout().unwrap()`;临界区不保护需回滚的不变量,丢弃 PoisonError 安全 | [engine.rs:90-93](src/engine.rs)、[122](src/engine.rs) |
| F3 | 失败字符只记 `U+{:04X}` 码点,不再回显原字符 —— UIPI 全拦截场景下日志无法再拼出剪贴板明文 | [engine.rs:244-246](src/engine.rs) |
| F4 | `GlobalHotKeyManager::new()` 改为 `match`,失败降级为"无热键模式":日志面板显示 `[错误]` 提示,注册与监听线程仅在创建成功时执行;`App` 持 `Option<GlobalHotKeyManager>` | [gui.rs:120-133](src/gui.rs)、[104](src/gui.rs) |
| F5 | **重设计为会话代号(GEN)**:`start_typing` 原子取号,`abort_typing` 只递增代号,`被中止 = 代号 != 自己的代号`。任意线程任意时刻 abort 都必然被感知,丢失中止窗口从设计上消除;历史残留信号问题随之消失,无需清除逻辑 | [engine.rs:74-127](src/engine.rs)、[277-280](src/engine.rs) |
| F6 | README 新增"安全须知"章节(终端命令执行、键盘记录、剪贴板信任风险) | [README.md](README.md) |
| F7 | 监听线程退出语义在注释中说明(下一个热键事件因 send 失败退出;最坏随进程回收,良性) | [gui.rs:136-138](src/gui.rs) |

**验证结果**:

1. `cargo build`(debug)通过;`cargo build --release`(LTO)通过,产出 [target/release/csit-acpa.exe](target/release/csit-acpa.exe);
2. `cargo test` — 新增 2 个单元测试全部通过:
   - `generation_abort_and_sleep_mechanics`:未中止正常睡眠 / 已中止立即返回 / 新代号不受历史中止影响 / 睡眠中被另一线程 abort 立即唤醒(验证 Condvar 唤醒链路);
   - `poisoned_lock_does_not_break_abort`:持锁 panic 使 `SLEEP_LOCK` 中毒后,`lock_sleep` 仍可正常加锁且代号机制照常工作(直接验证 F2);
   - 测试刻意不调用 `start_typing`/`perform_typing`(那会向真实焦点窗口注入按键、读取真实剪贴板),仅验证机制本身;
3. `cargo clippy --all-targets` 零警告;
4. panic 点复查:生产代码(非 `#[cfg(test)]`)**panic 点数量为 0**(修复前 4 处);
5. `cargo audit` 复扫:0 漏洞(依赖未变更,4 条 unmaintained 警告同前)。

**行为保持性说明**:会话代号重设计对用户可见行为无变化 —— F8 启动、F9 中止、重复 F8 报 BUSY、中止后再 F8 正常开新会话,均与原设计一致;唯一语义增强是 F8 取号瞬间若恰有 F9 交错,F9 不再可能被吞掉。
