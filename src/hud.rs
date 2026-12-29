//! 右上角任务 HUD：`render_gui_post` + `event.draw`。
//! 坐标单位全程使用 GUI 像素（`DrawContext` 文档约定 logical GUI pixels）。
//! 大字模式开启时整体缩放 1.2 倍，所有坐标与字号统一乘 `s`，不引入二次缩放错位。

use mod_api::{ClientHost, DrawContext, HudMode};

use crate::progress::{QuestProgress, QuestStatus, status_from_code};
use crate::quest_def::{Quest, catalog};

const COL_BG: u32 = 0xA0101014;       // 半透明黑底
const COL_ACCENT: u32 = 0xFFE0B84C;    // 左侧金色竖条
const COL_WHITE: u32 = 0xFFFFFFFF;     // 标题白
const COL_GRAY: u32 = 0xFFC8C8C8;      // 进度/描述灰
const COL_GOLD: u32 = 0xFFFFD866;      // 可领奖提示

/// 按像素宽度截断字符串（超出时末尾补 `..`）。`scale` 为文字缩放倍率。
pub fn fit_text(measure: &dyn DrawContext, text: &str, max_w: f32, scale: f32) -> String {
    if measure.text_width(text) * scale <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 2 {
        return text.to_string();
    }
    let mut lo = 0usize;
    let mut hi = chars.len() - 1;
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let cand: String = chars[..mid].iter().collect::<String>() + "..";
        if measure.text_width(&cand) * scale <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>() + ".."
}

/// HUD 面板矩形（逻辑 180x40，右上角边距 8,6，大字模式保持右上角锚点放大）。
pub fn hud_panel_rect(sw: f32, scale: f32) -> [f32; 4] {
    let w = 180.0 * scale;
    let h = 40.0 * scale;
    [sw - w - 8.0, 6.0, w, h]
}

fn short_desc(text: &str) -> String {
    text.split('\n').next().unwrap_or("").trim().to_string()
}

pub fn draw_hud(host: &dyn ClientHost, raw_draw: &mut dyn DrawContext, st: &QuestProgress) {
    if !crate::setting_bool(&crate::SET_HUD_SHOWN, host, true) {
        return;
    }
    if host.hud_mode() != HudMode::AllVisible {
        return;
    }
    let Some(tid) = st.tracked_id.as_deref() else { return };
    let Some(qi) = catalog().find(tid) else { return };
    let q = &catalog().quests[qi];

    let scale = if crate::setting_bool(&crate::SET_BIG_TEXT, host, false) { 1.2 } else { 1.0 };
    let [sw, _sh] = raw_draw.size();
    let r = hud_panel_rect(sw, scale);

    draw_hud_body(raw_draw, r, scale, q, st, qi);
}

pub fn draw_hud_body(d: &mut dyn DrawContext, r: [f32; 4], s: f32, q: &Quest, st: &QuestProgress, _qi: usize) {
    // 客户端只读服务端下发的同步快照（0=未解锁 1=进行中 2=可领取 3=已完成），
    // 不在客户端做 prerequisites/进度判定，避免与服务端结论不一致。
    let (code, cur) = st.synced_view.get(&q.id).copied().unwrap_or((0, 0));
    let status = status_from_code(code);
    d.fill(r, COL_BG);
    let bar_col = if status == QuestStatus::ReadyToClaim { COL_GOLD } else { COL_ACCENT };
    d.fill([r[0], r[1], 2.0 * s, r[3]], bar_col);

    let text_x = r[0] + 7.0 * s;
    let max_w = r[2] - 12.0 * s;

    let title = fit_text(d, &format!("✦ {}", q.title), max_w, s);
    d.text_scaled(&title, [text_x, r[1] + 4.0 * s], s, COL_WHITE, true);

    let (prog_line, prog_col) = match status {
        QuestStatus::ReadyToClaim => ("可领取奖励！".to_string(), COL_GOLD),
        QuestStatus::Completed => (format!("{cur} / {} (已完成)", q.objective.count), COL_GRAY),
        _ => (format!("{cur} / {}", q.objective.count), COL_GRAY),
    };
    let prog_fit = fit_text(d, &prog_line, max_w, s);
    d.text_scaled(&prog_fit, [text_x, r[1] + 16.0 * s], s, prog_col, false);

    let desc = fit_text(d, &short_desc(&q.description), max_w, s);
    d.text_scaled(&desc, [text_x, r[1] + 28.0 * s], s, COL_GRAY, false);
}
