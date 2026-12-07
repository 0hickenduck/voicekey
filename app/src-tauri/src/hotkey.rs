//! 长按键：按住超过阈值开始、松开结束（单个修饰键或自定义组合）。点按快捷键：单个修饰键在阈值内松开，或 组合键按下（吞掉不传给前台 App）
use crate::settings::{Combo, Shortcut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use voicekey_platform::{self as pf, KeyEvent, KeyKind, Special};

const THRESHOLD: Duration = Duration::from_millis(300);
const MOD_MASK: u8 = pf::CTRL | pf::ALT | pf::SHIFT | pf::META;
/// Windows 未分配的虚拟键，用来打断 Alt/Win 单独松开
const MENU_MASK: u32 = 0xE8;

#[derive(Debug, Clone)]
pub enum HotEvent {
    Press,
    LongPress,
    Release,
    Tap,
    /// 长按被取消，或短按没有变成点按
    Cancel,
    Escape,
    Pick(Special),
    Recorded(Option<Shortcut>),
    RecordedHold(Option<Combo>),
    RecordedPaste(Option<Shortcut>),
    /// 粘贴快捷键：等修饰键全部松开后发出，避免和模拟的 Ctrl+V 叠成别的组合
    PasteLast,
    /// 鼠标中键点按
    MouseTap,
}

#[derive(Default)]
pub struct Config {
    /// 单个修饰键长按；自定义组合时为 0
    pub hold: u32,
    pub chord: Option<Chord>,
    pub tap: Option<Shortcut>,
    pub paste: Option<Shortcut>,
    pub middle: bool,
}

/// 长按组合：若干修饰键（区分左右）+ 至多一个普通键
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chord {
    pub mods: Vec<u32>,
    pub key: Option<u32>,
}

impl Config {
    pub fn set_hold(&mut self, codes: &[u32]) {
        (self.hold, self.chord) = match codes {
            [] => (0, None),
            [c] if pf::modifier(*c).is_some() => (*c, None),
            _ => {
                let (mods, keys): (Vec<u32>, Vec<u32>) = codes.iter().partition(|c| pf::modifier(**c).is_some());
                (0, Some(Chord { mods, key: keys.first().copied() }))
            }
        };
    }
}

/// 可作长按的组合：纯修饰键；单个 F 键；或 修饰键+一个键（只有 Shift 时不行，否则打不了大写）
pub fn valid_hold(codes: &[u32]) -> bool {
    let keys: Vec<u32> = codes.iter().copied().filter(|c| pf::modifier(*c).is_none()).collect();
    let strong_mod = codes.iter().any(|c| pf::modifier(*c).is_some_and(|(f, _)| f != pf::SHIFT));
    match keys.as_slice() {
        [] => !codes.is_empty(),
        [k] => pf::is_function_key(*k) || strong_mod,
        _ => false,
    }
}

#[derive(Default)]
pub struct Shared {
    pub config: RwLock<Config>,
    /// 候选面板打开时吞掉方向键/数字/回车/Esc（只在起点窗口、且没按别的修饰键时）
    pub picking: AtomicBool,
    /// 候选面板的起点窗口（`FrontApp::root_id`：Windows 根拥有者窗口 / macOS pid）；0 = 不限窗口
    pub origin: AtomicIsize,
    /// 设置里录制快捷键
    pub recording: AtomicBool,
    /// 录制目标是长按组合（否则为点按快捷键）
    pub record_hold: AtomicBool,
    /// 录制目标是粘贴快捷键
    pub record_paste: AtomicBool,
    /// 托盘「暂停监听」
    pub paused: AtomicBool,
}

#[derive(Default)]
struct State {
    down_code: Option<u32>,
    swallowed_code: Option<u32>,
    pressed_at: Option<Instant>,
    cancelled: bool,
    active: bool,
    gen: u64,
    /// Windows：被吞掉、尚未重放的修饰键按下
    held_swallowed: bool,
    tapped: bool,
    /// 录制：单独按下的修饰键（多个修饰键同时按下时为 None 且 multi=true）
    rec_pending: Option<u32>,
    rec_multi: bool,
    /// 录制长按组合：当前按住的键、本轮按过的全部键
    rec_held: Vec<(u32, String)>,
    rec_peak: Vec<(u32, String)>,
    /// 组合长按：当前按住的修饰键与普通键
    held_mods: Vec<u32>,
    held_key: Option<u32>,
    chord_on: bool,
    chord_active: bool,
    /// 粘贴快捷键已按下，等修饰键松开
    paste_pending: bool,
}

pub fn start(shared: Arc<Shared>, tx: UnboundedSender<HotEvent>) {
    let state = Arc::new(Mutex::new(State::default()));
    pf::start_hook(Box::new(move |e| handle(&shared, &state, &tx, e, pf::is_foreground_root)));
}

/// 前台仍是候选面板的起点窗口；没记录起点（单渠道、中键会话）时不限窗口
fn at_origin(sh: &Shared, in_front: fn(isize) -> bool) -> bool {
    let id = sh.origin.load(Ordering::Relaxed);
    id == 0 || in_front(id)
}

/// 除了正按着说话的长按键以外的修饰键。按住长按键时按 Esc/回车仍照旧取消/上屏
fn foreign_mods(cfg: &Config, s: &State, e: &KeyEvent) -> u8 {
    let mut own = 0;
    if s.active {
        own |= s.down_code.and_then(pf::modifier).map_or(0, |(f, _)| f);
    }
    if s.chord_active {
        for &m in cfg.chord.iter().flat_map(|c| &c.mods) {
            own |= pf::modifier(m).map_or(0, |(f, _)| f);
        }
    }
    e.mods & MOD_MASK & !own
}

pub fn start_mouse(shared: Arc<Shared>, tx: UnboundedSender<HotEvent>) {
    let mut swallowed = false;
    pf::start_middle_hook(Box::new(move |down| middle(&shared, &tx, &mut swallowed, down)));
}

/// 中键按下发出点按并吞掉；对应的松开也吞掉。关闭、暂停、录制快捷键时原样放行
fn middle(sh: &Shared, tx: &UnboundedSender<HotEvent>, swallowed: &mut bool, down: bool) -> bool {
    if !down {
        return std::mem::take(swallowed);
    }
    if !sh.config.read().unwrap().middle || sh.paused.load(Ordering::Relaxed) || sh.recording.load(Ordering::Relaxed) {
        return false;
    }
    *swallowed = true;
    let _ = tx.send(HotEvent::MouseTap);
    true
}

/// in_front：前台窗口是否为该起点（`pf::is_foreground_root`；测试里替换）
fn handle(
    sh: &Shared,
    st: &Arc<Mutex<State>>,
    tx: &UnboundedSender<HotEvent>,
    e: &KeyEvent,
    in_front: fn(isize) -> bool,
) -> bool {
    if sh.recording.load(Ordering::Relaxed) {
        let mut s = st.lock().unwrap();
        return if sh.record_hold.load(Ordering::Relaxed) { record_hold(sh, &mut s, tx, e) } else { record(sh, &mut s, tx, e) };
    }
    // Acquire：与 controller 写 picking 的 Release 配对，读到 true 时 origin 已是本次会话的起点
    let picking = sh.picking.load(Ordering::Acquire);
    if e.kind == KeyKind::Down && picking {
        if let Some(k) = pf::special(e.code) {
            // 只接管起点窗口里不带修饰键的选择键；切走后或按组合键（Shift+Enter、Ctrl+1）原样放行，Esc 也不取消
            let plain = foreign_mods(&sh.config.read().unwrap(), &st.lock().unwrap(), e) == 0;
            if plain && at_origin(sh, in_front) {
                let _ = tx.send(HotEvent::Pick(k));
                return true;
            }
        }
    }
    if sh.paused.load(Ordering::Relaxed) {
        return false;
    }
    let cfg = sh.config.read().unwrap();
    let mut s = st.lock().unwrap();
    if s.paste_pending && e.kind == KeyKind::Modifier(false) && e.mods & MOD_MASK == 0 {
        s.paste_pending = false;
        let _ = tx.send(HotEvent::PasteLast);
    }
    if let Some(c) = cfg.chord.as_ref() {
        if chord(c, &mut s, st, tx, e) {
            return true;
        }
    }
    match e.kind {
        KeyKind::Down => {
            // 候选面板打开时 Esc 只由上面接管；这里是单渠道/中键会话，不吞键，是否取消由会话决定
            if pf::special(e.code) == Some(Special::Escape)
                && !e.repeat
                && !picking
                && foreign_mods(&cfg, &s, e) == 0
                && at_origin(sh, in_front)
            {
                let _ = tx.send(HotEvent::Escape);
            }
            if let Some(p) = cfg.paste.as_ref() {
                if e.code == p.code && e.mods & MOD_MASK == p.mods {
                    s.swallowed_code = Some(e.code);
                    if !e.repeat {
                        // 吞掉的键里含 Alt/Win 时，单独松开它会激活菜单栏/开始菜单；补一个无意义按键打断
                        if cfg!(windows) && p.mods & (pf::ALT | pf::META) != 0 {
                            pf::inject_key(MENU_MASK, true);
                            pf::inject_key(MENU_MASK, false);
                        }
                        if p.mods == 0 {
                            let _ = tx.send(HotEvent::PasteLast);
                        } else {
                            s.paste_pending = true;
                        }
                    }
                    return true;
                }
            }
            if let Some(t) = cfg.tap.as_ref().filter(|t| !t.is_modifier()) {
                if e.code == t.code && e.mods & MOD_MASK == t.mods {
                    s.swallowed_code = Some(e.code);
                    if !e.repeat {
                        let _ = tx.send(HotEvent::Tap);
                    }
                    return true;
                }
            }
            if s.down_code.is_some() && !s.active {
                cancel_pending(&mut s, tx);
            }
            false
        }
        KeyKind::Up => {
            if s.swallowed_code == Some(e.code) {
                s.swallowed_code = None;
                return true;
            }
            false
        }
        KeyKind::Modifier(pressed) => {
            let tap_code = cfg.tap.as_ref().filter(|t| t.is_modifier()).map(|t| t.code);
            let ours = e.code == s.down_code.unwrap_or(e.code) && (e.code == cfg.hold || Some(e.code) == tap_code);
            if !ours {
                if s.down_code.is_some() && !s.active {
                    cancel_pending(&mut s, tx);
                }
                return false;
            }
            if pressed && s.down_code.is_none() {
                s.down_code = Some(e.code);
                s.pressed_at = Some(Instant::now());
                s.cancelled = false;
                s.tapped = false;
                s.gen += 1;
                let _ = tx.send(HotEvent::Press);
                if e.code == cfg.hold {
                    let (gen, st, tx) = (s.gen, st.clone(), tx.clone());
                    std::thread::spawn(move || {
                        std::thread::sleep(THRESHOLD);
                        let mut s = st.lock().unwrap();
                        if s.gen == gen && s.down_code.is_some() && !s.cancelled {
                            s.active = true;
                            let _ = tx.send(HotEvent::LongPress);
                        }
                    });
                }
                s.held_swallowed = cfg!(windows);
                return s.held_swallowed;
            }
            if pressed {
                return s.held_swallowed;
            }
            if s.down_code.is_none() {
                return false;
            }
            s.down_code = None;
            s.gen += 1;
            let swallowed = std::mem::take(&mut s.held_swallowed);
            if s.active {
                s.active = false;
                let _ = tx.send(HotEvent::Release);
            } else if Some(e.code) == tap_code
                && !s.cancelled
                && s.pressed_at.is_some_and(|t| t.elapsed() < THRESHOLD)
            {
                s.tapped = true;
                let _ = tx.send(HotEvent::Tap);
            } else if swallowed {
                let _ = tx.send(HotEvent::Cancel);
                // 普通短按：原样重放
                pf::inject_key(e.code, true);
                pf::inject_key(e.code, false);
            } else {
                let _ = tx.send(HotEvent::Cancel);
            }
            swallowed
        }
    }
}

/// 按住期间按了别的键：放弃本次长按/点按，并把吞掉的修饰键补发给系统以保留组合键
fn cancel_pending(s: &mut State, tx: &UnboundedSender<HotEvent>) {
    if s.cancelled {
        return;
    }
    s.cancelled = true;
    s.gen += 1;
    let _ = tx.send(HotEvent::Cancel);
    if std::mem::take(&mut s.held_swallowed) {
        if let Some(c) = s.down_code {
            pf::inject_key(c, true);
        }
    }
}

/// 组合长按：全部按齐（且无多余键）计时，超过阈值开始；任一组合键松开即结束。返回 true 吞掉组合里的普通键
fn chord(c: &Chord, s: &mut State, st: &Arc<Mutex<State>>, tx: &UnboundedSender<HotEvent>, e: &KeyEvent) -> bool {
    track(s, e);
    let exact = s.held_key == c.key && s.held_mods.len() == c.mods.len() && c.mods.iter().all(|m| s.held_mods.contains(m));
    let kept = c.mods.iter().all(|m| s.held_mods.contains(m)) && (c.key.is_none() || s.held_key == c.key);
    // 含普通键时只在该键按下那一刻开始，避免先按键再按修饰键时误触
    let starts = c.key.is_none() || (e.kind == KeyKind::Down && Some(e.code) == c.key && !e.repeat);
    if !s.chord_on && exact && starts {
        if s.down_code.is_some() && !s.active {
            cancel_pending(s, tx);
        }
        s.chord_on = true;
        s.gen += 1;
        let _ = tx.send(HotEvent::Press);
        let (gen, st, tx) = (s.gen, st.clone(), tx.clone());
        std::thread::spawn(move || {
            std::thread::sleep(THRESHOLD);
            let mut s = st.lock().unwrap();
            if s.gen == gen && s.chord_on {
                s.chord_active = true;
                let _ = tx.send(HotEvent::LongPress);
            }
        });
    } else if s.chord_on && !(if s.chord_active { kept } else { exact }) {
        s.chord_on = false;
        s.gen += 1;
        let _ = tx.send(if std::mem::take(&mut s.chord_active) { HotEvent::Release } else { HotEvent::Cancel });
    }
    if s.chord_on && e.kind == KeyKind::Down && Some(e.code) == c.key {
        s.swallowed_code = Some(e.code);
        return true;
    }
    false
}

fn track(s: &mut State, e: &KeyEvent) {
    match e.kind {
        KeyKind::Modifier(down) => {
            if pf::modifier(e.code).is_none() {
                return;
            }
            s.held_mods.retain(|&c| c != e.code);
            if down {
                s.held_mods.push(e.code);
            } else if e.mods & (MOD_MASK | pf::FN) == 0 {
                s.held_mods.clear();
            }
        }
        KeyKind::Down => {
            // 以当前标志位纠正漏掉的修饰键松开
            s.held_mods.retain(|&c| pf::modifier(c).is_some_and(|(f, _)| e.mods & f != 0));
            if !e.repeat {
                s.held_key = Some(e.code);
            }
        }
        KeyKind::Up => {
            if s.held_key == Some(e.code) {
                s.held_key = None;
            }
        }
    }
}

/// 录制下一次按键：单独点按一个修饰键，或按下 修饰键+键；Esc 取消。粘贴快捷键不接受单个修饰键
fn record(sh: &Shared, s: &mut State, tx: &UnboundedSender<HotEvent>, e: &KeyEvent) -> bool {
    let paste = sh.record_paste.load(Ordering::Relaxed);
    let done = |sc: Option<Shortcut>| {
        sh.recording.store(false, Ordering::Relaxed);
        let _ = tx.send(if paste { HotEvent::RecordedPaste(sc) } else { HotEvent::Recorded(sc) });
    };
    match e.kind {
        KeyKind::Down => {
            let mods = e.mods & MOD_MASK;
            if pf::special(e.code) == Some(Special::Escape) && mods == 0 {
                done(None);
            } else if mods != 0 || pf::is_function_key(e.code) {
                done(Some(Shortcut { code: e.code, mods, name: pf::key_name(e) }));
            }
        }
        KeyKind::Modifier(true) => {
            if s.rec_pending.is_none() && !s.rec_multi {
                s.rec_pending = Some(e.code);
            } else {
                s.rec_pending = None;
                s.rec_multi = true;
            }
        }
        KeyKind::Modifier(false) => {
            if s.rec_pending == Some(e.code) && paste {
                s.rec_pending = None;
            } else if s.rec_pending == Some(e.code) {
                s.rec_pending = None;
                done(Some(Shortcut { code: e.code, mods: 0, name: pf::key_name(e) }));
            } else if e.mods & (MOD_MASK | pf::FN) == 0 {
                s.rec_pending = None;
                s.rec_multi = false;
            }
        }
        KeyKind::Up => {}
    }
    if !sh.recording.load(Ordering::Relaxed) {
        s.rec_pending = None;
        s.rec_multi = false;
    }
    true
}

/// 录制长按组合：按住一组键，松开任意一个时记录本轮按过的全部键；不合法则继续等待。Esc 取消
fn record_hold(sh: &Shared, s: &mut State, tx: &UnboundedSender<HotEvent>, e: &KeyEvent) -> bool {
    let is_mod = pf::modifier(e.code).is_some();
    match e.kind {
        KeyKind::Down if e.repeat => {}
        KeyKind::Down if s.rec_held.is_empty() && pf::special(e.code) == Some(Special::Escape) => {
            sh.recording.store(false, Ordering::Relaxed);
            let _ = tx.send(HotEvent::RecordedHold(None));
        }
        KeyKind::Down | KeyKind::Modifier(true) if is_mod == (e.kind != KeyKind::Down) => {
            if !s.rec_held.iter().any(|(c, _)| *c == e.code) {
                let k = (e.code, pf::key_name(e));
                if !s.rec_peak.iter().any(|(c, _)| *c == e.code) {
                    s.rec_peak.push(k.clone());
                }
                s.rec_held.push(k);
            }
        }
        KeyKind::Up | KeyKind::Modifier(false) => {
            s.rec_held.retain(|(c, _)| *c != e.code);
            let mut peak = std::mem::take(&mut s.rec_peak);
            peak.sort_by_key(|(c, _)| pf::modifier(*c).is_none());
            let codes: Vec<u32> = peak.iter().map(|(c, _)| *c).collect();
            if valid_hold(&codes) {
                let name = peak.into_iter().map(|(_, n)| n).collect::<Vec<_>>().join(" + ");
                sh.recording.store(false, Ordering::Relaxed);
                let _ = tx.send(HotEvent::RecordedHold(Some(Combo { codes, name })));
            } else {
                s.rec_peak = s.rec_held.clone();
            }
        }
        _ => {}
    }
    if !sh.recording.load(Ordering::Relaxed) {
        s.rec_held.clear();
        s.rec_peak.clear();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: KeyKind, code: u32, mods: u8) -> KeyEvent {
        KeyEvent { kind, code, mods, repeat: false, chars: None }
    }

    fn mod_code(flag: u8) -> u32 {
        (0..256).find(|&c| pf::modifier(c).is_some_and(|(f, _)| f == flag)).unwrap()
    }

    fn plain_key() -> u32 {
        (0..256).find(|&c| pf::modifier(c).is_none() && !pf::is_function_key(c) && pf::special(c).is_none()).unwrap()
    }

    #[test]
    fn valid_hold_rules() {
        let (ctrl, alt, shift, k) = (mod_code(pf::CTRL), mod_code(pf::ALT), mod_code(pf::SHIFT), plain_key());
        assert!(valid_hold(&[ctrl]));
        assert!(valid_hold(&[ctrl, alt]));
        assert!(valid_hold(&[alt, k]));
        assert!(!valid_hold(&[shift, k]));
        assert!(!valid_hold(&[k]));
        assert!(!valid_hold(&[]));
    }

    #[test]
    fn chord_press_long_press_and_release() {
        let (ctrl, alt) = (mod_code(pf::CTRL), mod_code(pf::ALT));
        let (cflag, aflag) = (pf::modifier(ctrl).unwrap().0, pf::modifier(alt).unwrap().0);
        let mut cfg = Config::default();
        cfg.set_hold(&[ctrl, alt]);
        let c = cfg.chord.clone().unwrap();
        let st = Arc::new(Mutex::new(State::default()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let step = |e: KeyEvent| chord(&c, &mut st.lock().unwrap(), &st, &tx, &e);
        step(ev(KeyKind::Modifier(true), ctrl, cflag));
        assert!(rx.try_recv().is_err());
        step(ev(KeyKind::Modifier(true), alt, cflag | aflag));
        assert!(matches!(rx.try_recv(), Ok(HotEvent::Press)));
        std::thread::sleep(THRESHOLD + Duration::from_millis(100));
        assert!(matches!(rx.try_recv(), Ok(HotEvent::LongPress)));
        step(ev(KeyKind::Modifier(false), alt, cflag));
        assert!(matches!(rx.try_recv(), Ok(HotEvent::Release)));
    }

    #[test]
    fn middle_click_taps_only_when_enabled() {
        let sh = Shared::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut sw = false;
        assert!(!middle(&sh, &tx, &mut sw, true));
        assert!(!middle(&sh, &tx, &mut sw, false));
        assert!(rx.try_recv().is_err());
        sh.config.write().unwrap().middle = true;
        assert!(middle(&sh, &tx, &mut sw, true));
        assert!(matches!(rx.try_recv(), Ok(HotEvent::MouseTap)));
        assert!(middle(&sh, &tx, &mut sw, false));
        sh.paused.store(true, Ordering::Relaxed);
        assert!(!middle(&sh, &tx, &mut sw, true));
        assert!(!middle(&sh, &tx, &mut sw, false));
    }

    #[test]
    fn paste_fires_after_modifiers_released() {
        let (ctrl, shift, k) = (mod_code(pf::CTRL), mod_code(pf::SHIFT), plain_key());
        let (cflag, sflag) = (pf::CTRL, pf::SHIFT);
        let sh = Shared::default();
        sh.config.write().unwrap().paste = Some(Shortcut { code: k, mods: cflag | sflag, name: "Z".into() });
        let st = Arc::new(Mutex::new(State::default()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let step = |e: KeyEvent| handle(&sh, &st, &tx, &e, |_| true);
        step(ev(KeyKind::Modifier(true), ctrl, cflag));
        step(ev(KeyKind::Modifier(true), shift, cflag | sflag));
        assert!(step(ev(KeyKind::Down, k, cflag | sflag)));
        assert!(step(ev(KeyKind::Up, k, cflag | sflag)));
        step(ev(KeyKind::Modifier(false), shift, cflag));
        assert!(!std::iter::from_fn(|| rx.try_recv().ok()).any(|e| matches!(e, HotEvent::PasteLast)));
        step(ev(KeyKind::Modifier(false), ctrl, 0));
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|e| matches!(e, HotEvent::PasteLast)));
        // 只按 Ctrl+Z 不触发
        step(ev(KeyKind::Modifier(true), ctrl, cflag));
        assert!(!step(ev(KeyKind::Down, k, cflag)));
        step(ev(KeyKind::Modifier(false), ctrl, 0));
        assert!(!std::iter::from_fn(|| rx.try_recv().ok()).any(|e| matches!(e, HotEvent::PasteLast)));
    }

    fn special_code(k: Special) -> u32 {
        (0..256).find(|&c| pf::special(c) == Some(k)).unwrap()
    }

    fn drain(rx: &mut tokio::sync::mpsc::UnboundedReceiver<HotEvent>) -> Vec<HotEvent> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    const ORIGIN: isize = 42;

    fn picking_shared() -> Shared {
        let sh = Shared::default();
        sh.origin.store(ORIGIN, Ordering::Relaxed);
        sh.picking.store(true, Ordering::Relaxed);
        sh
    }

    #[test]
    fn hotkey_picking_takes_plain_keys_in_origin_window() {
        let sh = picking_shared();
        let st = Arc::new(Mutex::new(State::default()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let at_origin = |id: isize| id == ORIGIN;
        for k in [Special::Enter, Special::Digit(1), Special::Digit(9), Special::Up, Special::Down, Special::Escape] {
            assert!(handle(&sh, &st, &tx, &ev(KeyKind::Down, special_code(k), 0), at_origin), "{k:?} 应被接管");
            assert!(matches!(drain(&mut rx).as_slice(), [HotEvent::Pick(p)] if *p == k));
        }
    }

    #[test]
    fn hotkey_picking_passes_modified_keys_through() {
        let sh = picking_shared();
        let st = Arc::new(Mutex::new(State::default()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let at_origin = |id: isize| id == ORIGIN;
        let (enter, one, esc) = (special_code(Special::Enter), special_code(Special::Digit(1)), special_code(Special::Escape));
        // Shift+Enter（聊天框换行）、Ctrl+1（切标签）、Alt+Enter、Win+1、Shift+Esc：放行，不选不取消
        for (code, mods) in [(enter, pf::SHIFT), (one, pf::CTRL), (enter, pf::ALT), (one, pf::META), (esc, pf::SHIFT)] {
            assert!(!handle(&sh, &st, &tx, &ev(KeyKind::Down, code, mods), at_origin));
            assert!(drain(&mut rx).is_empty());
        }
    }

    #[test]
    fn hotkey_picking_ignores_other_windows() {
        let sh = picking_shared();
        let st = Arc::new(Mutex::new(State::default()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let elsewhere = |id: isize| id != ORIGIN;
        for k in [Special::Enter, Special::Digit(2), Special::Up, Special::Escape] {
            assert!(!handle(&sh, &st, &tx, &ev(KeyKind::Down, special_code(k), 0), elsewhere), "{k:?} 应放行");
            // 尤其 Esc：别的窗口里关弹窗不会取消这段口述
            assert!(drain(&mut rx).is_empty(), "{k:?} 不应触发选择或取消");
        }
    }

    #[test]
    fn hotkey_escape_without_panel_is_reported_but_not_swallowed() {
        // 单渠道/中键会话：picking=false、无起点。Esc 原样放行，交给会话判断（中键会话忽略，见 controller）
        let sh = Shared::default();
        let st = Arc::new(Mutex::new(State::default()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let esc = special_code(Special::Escape);
        assert!(!handle(&sh, &st, &tx, &ev(KeyKind::Down, esc, 0), |_| false));
        assert!(matches!(drain(&mut rx).as_slice(), [HotEvent::Escape]));
        // Ctrl+Shift+Esc（任务管理器）等组合不算取消
        assert!(!handle(&sh, &st, &tx, &ev(KeyKind::Down, esc, pf::CTRL | pf::SHIFT), |_| false));
        assert!(drain(&mut rx).is_empty());
        // 选择键不接管
        assert!(!handle(&sh, &st, &tx, &ev(KeyKind::Down, special_code(Special::Enter), 0), |_| true));
        assert!(drain(&mut rx).is_empty());
    }

    #[test]
    fn hotkey_holding_talk_key_still_picks_and_cancels() {
        // 按住长按键说话时，长按键本身不算「别的修饰键」
        let alt = mod_code(pf::ALT);
        let aflag = pf::modifier(alt).unwrap().0;
        let sh = picking_shared();
        sh.config.write().unwrap().set_hold(&[alt]);
        let st = Arc::new(Mutex::new(State::default()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let at_origin = |id: isize| id == ORIGIN;
        handle(&sh, &st, &tx, &ev(KeyKind::Modifier(true), alt, aflag), at_origin);
        std::thread::sleep(THRESHOLD + Duration::from_millis(100));
        assert!(matches!(drain(&mut rx).as_slice(), [HotEvent::Press, HotEvent::LongPress]));
        assert!(handle(&sh, &st, &tx, &ev(KeyKind::Down, special_code(Special::Escape), aflag), at_origin));
        assert!(matches!(drain(&mut rx).as_slice(), [HotEvent::Pick(Special::Escape)]));
        // 没有候选面板时（单渠道长按）同样能用 Esc 取消
        sh.picking.store(false, Ordering::Relaxed);
        sh.origin.store(0, Ordering::Relaxed);
        assert!(!handle(&sh, &st, &tx, &ev(KeyKind::Down, special_code(Special::Escape), aflag), |_| false));
        assert!(matches!(drain(&mut rx).as_slice(), [HotEvent::Escape]));
        // 还没进入长按（刚按下、可能只是 Alt+Enter 之类的组合）时，它仍算修饰键，组合照常交给系统
        let cfg = sh.config.read().unwrap();
        let enter = ev(KeyKind::Down, special_code(Special::Enter), aflag);
        let pending = State { down_code: Some(alt), ..State::default() };
        assert_eq!(foreign_mods(&cfg, &pending, &enter), aflag);
        let active = State { down_code: Some(alt), active: true, ..State::default() };
        assert_eq!(foreign_mods(&cfg, &active, &enter), 0);
        assert_eq!(foreign_mods(&cfg, &active, &ev(KeyKind::Down, enter.code, aflag | pf::SHIFT)), pf::SHIFT);
    }

    #[test]
    fn chord_short_press_cancels_and_swallows_key() {
        let (alt, k) = (mod_code(pf::ALT), plain_key());
        let aflag = pf::modifier(alt).unwrap().0;
        let mut cfg = Config::default();
        cfg.set_hold(&[alt, k]);
        let c = cfg.chord.clone().unwrap();
        let st = Arc::new(Mutex::new(State::default()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let step = |e: KeyEvent| chord(&c, &mut st.lock().unwrap(), &st, &tx, &e);
        assert!(!step(ev(KeyKind::Modifier(true), alt, aflag)));
        assert!(step(ev(KeyKind::Down, k, aflag)));
        assert!(matches!(rx.try_recv(), Ok(HotEvent::Press)));
        step(ev(KeyKind::Up, k, aflag));
        assert!(matches!(rx.try_recv(), Ok(HotEvent::Cancel)));
        std::thread::sleep(THRESHOLD + Duration::from_millis(100));
        assert!(rx.try_recv().is_err());
    }
}
