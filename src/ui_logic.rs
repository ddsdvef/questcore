//! 纯逻辑 UI 状态与几何（无 Host 依赖，可单测）：
//! - 任务屏布局比例（顶部极简栏 + 可折叠侧边栏 + 大主视图 + 底部工具条）与详情抽屉宽度；
//! - 节点树 `TreeView`：单指拖动只调用 `pan_by`（绝不改 zoom），缩放只由 +/- 按钮 / 百分比重置改变；
//! - 滚轮事件分流：拖拽期间一律忽略，节点树里滚轮只平移绝不缩放（触屏手势在部分路径会被合成为滚轮事件）；
//! - HUD 折叠动作解析、持久化值解析与 **GUI 像素**（与 `DrawContext::size()` / `host.cursor()` 同一坐标系）矩形。

pub const TOPBAR_H: f32 = 24.0;
pub const BOTTOMBAR_H: f32 = 20.0;
pub const SIDEBAR_W: f32 = 96.0;
pub const SIDEBAR_COLLAPSED_W: f32 = 30.0;
pub const PANEL_MARGIN: f32 = 2.0;
pub const DRAG_THRESHOLD: f32 = 7.0;

pub const DEFAULT_ZOOM: f32 = 0.85;
pub const MIN_ZOOM: f32 = 0.45;
pub const MAX_ZOOM: f32 = 1.8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    List,
    Tree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelAction {
    None,
    ScrollList,
    /// 节点树里滚轮只做平移，**绝不改 zoom**
    PanTree,
    ScrollSidebar,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreeView {
    pub pan: (f32, f32),
    pub zoom: f32,
}

impl Default for TreeView {
    fn default() -> Self {
        Self { pan: (0.0, 0.0), zoom: DEFAULT_ZOOM }
    }
}

impl TreeView {
    /// 平移：**只改 pan，不碰 zoom**。canvas 为当前画布逻辑矩形。
    pub fn pan_by(&mut self, dx: f32, dy: f32, canvas: [f32; 4]) {
        self.pan.0 += dx;
        self.pan.1 += dy;
        self.clamp_pan(canvas);
    }

    pub fn clamp_pan(&mut self, canvas: [f32; 4]) {
        let lim_x = (220.0 * 5.0 * self.zoom + canvas[2]).max(300.0);
        let lim_y = (108.0 * 8.0 * self.zoom + canvas[3]).max(300.0);
        self.pan.0 = self.pan.0.clamp(-lim_x, lim_x);
        self.pan.1 = self.pan.1.clamp(-lim_y, lim_y);
    }

    /// 缩放按钮 `+`：只由显式按钮触发。
    pub fn zoom_in(&mut self) {
        self.set_zoom(self.zoom * 1.18);
    }

    /// 缩放按钮 `-`：只由显式按钮触发。
    pub fn zoom_out(&mut self) {
        self.set_zoom(self.zoom / 1.18);
    }

    /// 点击百分比按钮：重置缩放回默认值（不改 pan）。
    pub fn reset_zoom(&mut self) {
        self.set_zoom(DEFAULT_ZOOM);
    }

    pub fn set_zoom(&mut self, z: f32) {
        self.zoom = z.clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// 重置视图：pan 归零 + zoom 回默认。
    pub fn reset(&mut self) {
        self.pan = (0.0, 0.0);
        self.zoom = DEFAULT_ZOOM;
    }

    pub fn zoom_percent(&self) -> i32 {
        (self.zoom * 100.0).round() as i32
    }
}

/// 滚轮事件分流（纯逻辑）。
/// - 正在拖拽（`dragging == true`）时任何滚轮都忽略：防止触屏拖动手势被合成为滚轮引发误缩放；
/// - 节点树里滚轮只做平移（`PanTree`），**缩放永远不会由滚轮触发**；
/// - 列表 / 侧边栏滚轮只做滚动。
pub fn wheel_action(
    mode: ViewMode,
    dragging: bool,
    in_list: bool,
    in_canvas: bool,
    in_sidebar: bool,
) -> WheelAction {
    if dragging {
        return WheelAction::None;
    }
    match mode {
        ViewMode::List => {
            if in_list {
                WheelAction::ScrollList
            } else if in_sidebar {
                WheelAction::ScrollSidebar
            } else {
                WheelAction::None
            }
        }
        ViewMode::Tree => {
            if in_canvas {
                WheelAction::PanTree
            } else if in_sidebar {
                WheelAction::ScrollSidebar
            } else {
                WheelAction::None
            }
        }
    }
}

// ============================================================================
// HUD 折叠动作 / 持久化
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudAction {
    Collapse,
    Expand,
    Toggle,
}

pub fn parse_hud_action(s: &str) -> Option<HudAction> {
    match s.trim().to_ascii_lowercase().as_str() {
        "collapse" | "fold" | "1" => Some(HudAction::Collapse),
        "expand" | "open" | "unfold" | "0" => Some(HudAction::Expand),
        "toggle" | "" => Some(HudAction::Toggle),
        _ => None,
    }
}

pub fn next_hud_collapsed(cur: bool, act: HudAction) -> bool {
    match act {
        HudAction::Collapse => true,
        HudAction::Expand => false,
        HudAction::Toggle => !cur,
    }
}

/// 设置持久化值与客户端缓存的合并：设置读取成功时以设置（落盘值）为准，读取失败才回落缓存。
/// 这保证「折叠状态重启后保持」：重启后缓存默认 false，但设置里存着 true → 结果 true。
pub fn resolve_hud_collapsed(setting: Option<bool>, cache: bool) -> bool {
    setting.unwrap_or(cache)
}

// ============================================================================
// HUD 几何（全部为 GUI 像素：与 `DrawContext::size()` 和 `host.cursor()` 一致）
// ============================================================================

/// HUD 距屏幕右边缘的固定留白（GUI 像素）。
pub const HUD_MARGIN_RIGHT: f32 = 4.0;

pub fn hud_x(sw: f32, pw: f32) -> f32 {
    (sw - pw - HUD_MARGIN_RIGHT).max(2.0)
}

pub fn hud_y(sh: f32, ph: f32, y_offset: f32) -> f32 {
    y_offset.clamp(0.0, (sh - ph - 1.0).max(0.0))
}

/// 折叠态胶囊矩形（GUI 像素）。`text_w`/`btn_w` 为缩放前逻辑宽度，内部只乘一次 `s`。
pub fn collapsed_hud_rect(sw: f32, sh: f32, s: f32, text_w: f32, btn_w: f32, y_offset: f32) -> [f32; 4] {
    let pw_l = (text_w.min(150.0) + btn_w + 9.0).clamp(70.0, 230.0);
    let pw = pw_l * s;
    let ph = 18.0 * s;
    [hud_x(sw, pw), hud_y(sh, ph, y_offset), pw, ph]
}

/// 展开态面板矩形（GUI 像素）。`content_w_l`/`ph_l` 为逻辑尺寸，内部只乘一次 `s`。
pub fn expanded_hud_rect(sw: f32, sh: f32, s: f32, content_w_l: f32, ph_l: f32, y_offset: f32) -> [f32; 4] {
    let max_w_l = (sw * 0.68 / s.max(0.01)).max(120.0);
    let pw = content_w_l.clamp(120.0, max_w_l) * s;
    let ph = (ph_l * s).min((sh - y_offset - 1.0).max(24.0));
    [hud_x(sw, pw), hud_y(sh, ph, y_offset), pw, ph]
}

pub fn rect_contains(r: [f32; 4], x: f32, y: f32) -> bool {
    r[2] > 0.0 && r[3] > 0.0 && x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3]
}

// ============================================================================
// 任务屏布局（顶部极简栏 + 可折叠侧边栏 + 大主视图 + 底部工具条）
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenMetrics {
    pub panel: [f32; 4],
    pub topbar: [f32; 4],
    pub bottombar: [f32; 4],
    pub sidebar: [f32; 4],
    pub main: [f32; 4],
}

pub fn sidebar_width(collapsed: bool) -> f32 {
    if collapsed { SIDEBAR_COLLAPSED_W } else { SIDEBAR_W }
}

pub fn sidebar_toggle(collapsed: bool) -> bool {
    !collapsed
}

pub fn screen_metrics(sw: f32, sh: f32, sidebar_collapsed: bool) -> ScreenMetrics {
    let px = PANEL_MARGIN;
    let py = PANEL_MARGIN;
    let pw = (sw - PANEL_MARGIN * 2.0).max(120.0);
    let ph = (sh - PANEL_MARGIN * 2.0).max(120.0);
    let topbar = [px, py, pw, TOPBAR_H];
    let bottombar = [px, py + ph - BOTTOMBAR_H, pw, BOTTOMBAR_H];
    let body_y = py + TOPBAR_H;
    let body_h = (ph - TOPBAR_H - BOTTOMBAR_H).max(40.0);
    let sbw = sidebar_width(sidebar_collapsed).min(pw * 0.3);
    let sidebar = [px, body_y, sbw, body_h];
    let main = [px + sbw, body_y, pw - sbw, body_h];
    ScreenMetrics { panel: [px, py, pw, ph], topbar, bottombar, sidebar, main }
}

/// 右侧详情抽屉宽度：约 31%，上限 200、且绝不超过画布的 34%，保证主视图仍保留 ≥66% 可见区域。
pub fn detail_width(canvas_w: f32) -> f32 {
    (canvas_w * 0.31).clamp(150.0, 200.0).min(canvas_w * 0.34).max(0.0)
}
