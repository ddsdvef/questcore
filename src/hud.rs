//! 右上角任务 HUD：`render_gui_post` + `event.draw`。
//! 坐标单位全程使用 GUI 像素（`DrawContext` 文档约定 logical GUI pixels）。
//! 大字模式开启时整体缩放 1.22 倍，所有坐标与字号统一乘 `s`，不引入二次缩放错位。
//!
//! 布局约定（按用户要求恢复原先右上角紧凑位置）：
//! - 面板固定在屏幕右上角，y 从 `HUD_TOP_Y`（6）起，**不**为避让原生 Back 按钮或 K 键而下移/偏移：
//!   K 键位置由玩家自行在按键设置里调整；HUD 保持原先紧凑位置（右缘距屏右 8）。
//! - 第一行：`✦ {headline}`（阶段标题，无 subtitle 回退 title）；
//! - 第二行：`{目标中文}：{cur}/{count}`（服务端同步进度）；
//! - 第三行：`short_hint`（无则 description），按像素宽度自动换行最多 2 行，绝不溢出面板；
//! - 折叠态（设置 `hud_collapsed`，在任务书底栏切换）：画一条细徽章，只有标题与进度。
//! - `hud_shown` / `big_text` 设置继续生效；客户端只读 `synced_view`，不本地推断状态。

use mod_api::{ClientHost, DrawContext, HudMode};

use crate::progress::{QuestProgress, QuestStatus, status_from_code};
use crate::quest_def::{Quest, catalog, headline, objective_line};

const COL_BG: u32 = 0xA0101014; // 半透明黑底
const COL_ACCENT: u32 = 0xFFE0B84C; // 左侧金色竖条
const COL_WHITE: u32 = 0xFFFFFFFF; // 标题白
const COL_GRAY: u32 = 0xFFC8C8C8; // 进度/描述灰
const COL_GOLD: u32 = 0xFFFFD866; // 可领奖提示

/// 右上角紧凑起始 y（恢复原先位置，不避让 K 键/Back）。
pub const HUD_TOP_Y: f32 = 6.0;
/// 面板右缘距屏幕右边的间距。
pub const HUD_RIGHT_MARGIN: f32 = 8.0;

/// 面板宽度（未缩放）与行高。
pub const HUD_W: f32 = 172.0;
pub const LINE_H: f32 = 11.0;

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

/// 按像素宽度自动换行（最多 `max_lines` 行，最后一行超出时截断）。
/// 纯排版逻辑，同时供 HUD 与单测核对不越界。
pub fn wrap_lines(
    measure: &dyn DrawContext,
    text: &str,
    max_w: f32,
    scale: f32,
    max_lines: usize,
) -> Vec<String> {
    let mut lines = Vec::new();
    if max_lines == 0 {
        return lines;
    }
    for para in text.split('\n') {
        if para.trim().is_empty() {
            continue;
        }
        let mut cur = String::new();
        for ch in para.trim().chars() {
            let mut test = cur.clone();
            test.push(ch);
            if !cur.is_empty() && measure.text_width(&test) * scale > max_w {
                lines.push(cur);
                cur = ch.to_string();
                if lines.len() >= max_lines {
                    let last = lines.len() - 1;
                    lines[last] = fit_text(measure, &lines[last], max_w, scale);
                    return lines;
                }
            } else {
                cur = test;
            }
        }
        if !cur.is_empty() && lines.len() < max_lines {
            lines.push(cur);
        }
        if lines.len() >= max_lines {
            break;
        }
    }
    // 若最后一行仍多了，统一截断
    if lines.len() == max_lines {
        let last = lines.len() - 1;
        let fitted = fit_text(measure, &lines[last], max_w, scale);
        lines[last] = fitted;
    }
    lines
}

/// HUD 面板矩形（右上角紧凑位置：y 从 `HUD_TOP_Y` 起，右缘距屏右 8）。
/// `rows` 为正文行数（折叠态为 0，仅两行；展开 3~5 行含换行）。
pub fn hud_panel_rect(sw: f32, scale: f32, rows: usize) -> [f32; 4] {
    let w = HUD_W * scale;
    let extra = rows as f32 * LINE_H * scale;
    let h = (26.0 + extra).max(26.0 * scale);
    let x = (sw - w - HUD_RIGHT_MARGIN).max(4.0);
    [x, HUD_TOP_Y, w, h]
}

/// 折叠态细徽章矩形（只一行，同样停在右上角紧凑位置）。
pub fn hud_strip_rect(sw: f32, scale: f32) -> [f32; 4] {
    let w = HUD_W * scale;
    let h = 14.0 * scale;
    let x = (sw - w - HUD_RIGHT_MARGIN).max(4.0);
    [x, HUD_TOP_Y, w, h]
}

/// 选 HUD 正文（第三行）文本：优先 `short_hint`，回退 `description`。
pub fn hud_hint(q: &Quest) -> String {
    if q.short_hint.is_empty() {
        q.description.split('\n').next().unwrap_or("").trim().to_string()
    } else {
        q.short_hint.clone()
    }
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

    let scale = if crate::setting_bool(&crate::SET_BIG_TEXT, host, false) { 1.22 } else { 1.0 };
    let [sw, _sh] = raw_draw.size();
    let cullapsed = crate::setting_bool(&crate::SET_HUD_COLLAPSED, host, false);

    if cullapsed {
        let r = hud_strip_rect(sw, scale);
        draw_hud_strip(raw_draw, r, scale, q, st);
        return;
    }

    // 先量正文第三行的换行数，再定面板高度
    let max_w = (HUD_W * scale - 12.0 * scale).max(40.0);
    let hint = hud_hint(q);
    let hint_lines = wrap_lines(raw_draw, &hint, max_w, scale, 2);
    let extra_rows = hint_lines.len().max(1) + 1; // 第二行进度 + 第三行提示（1~2 行）
    let r = hud_panel_rect(sw, scale, extra_rows);
    draw_hud_body(raw_draw, r, scale, q, st, &hint_lines);
}

/// 折叠态：一条细徽章 + 标题 + 进度，全部单行截断。
pub fn draw_hud_strip(d: &mut dyn DrawContext, r: [f32; 4], s: f32, q: &Quest, st: &QuestProgress) {
    let (code, cur) = st.synced_view.get(&q.id).copied().unwrap_or((0, 0));
    let status = status_from_code(code);
    d.fill(r, COL_BG);
    let bar_col = if status == QuestStatus::ReadyToClaim { COL_GOLD } else { COL_ACCENT };
    d.fill([r[0], r[1], 2.0 * s, r[3]], bar_col);
    let text_x = r[0] + 6.0 * s;
    let max_w = (r[2] - 10.0 * s).max(20.0);
    let status_txt = if status == QuestStatus::ReadyToClaim {
        "可领取".to_string()
    } else {
        format!("{cur}/{}", q.objective.count)
    };
    let tail_w = d.text_width(&status_txt) * s + 4.0 * s;
    let head = fit_text(d, &format!("✦ {}", headline(q)), max_w - tail_w, s);
    d.text_scaled(&head, [text_x, r[1] + 2.0 * s], s, COL_WHITE, false);
    let hw = d.text_width(&head) * s;
    let scol = if status == QuestStatus::ReadyToClaim { COL_GOLD } else { COL_GRAY };
    d.text_scaled(
        &status_txt,
        [text_x + hw + 4.0 * s, r[1] + 2.0 * s],
        s,
        scol,
        false,
    );
}

/// 展开态：第一行标题（headline），第二行「目标：cur/count」，第三行 short_hint（最多 2 行）。
pub fn draw_hud_body(
    d: &mut dyn DrawContext,
    r: [f32; 4],
    s: f32,
    q: &Quest,
    st: &QuestProgress,
    hint_lines: &[String],
) {
    let (code, cur) = st.synced_view.get(&q.id).copied().unwrap_or((0, 0));
    let status = status_from_code(code);
    d.fill(r, COL_BG);
    let bar_col = if status == QuestStatus::ReadyToClaim { COL_GOLD } else { COL_ACCENT };
    d.fill([r[0], r[1], 2.0 * s, r[3]], bar_col);

    let text_x = r[0] + 7.0 * s;
    let max_w = (r[2] - 12.0 * s).max(40.0);

    let title = fit_text(d, &format!("✦ {}", headline(q)), max_w, s);
    d.text_scaled(&title, [text_x, r[1] + 3.0 * s], s, COL_WHITE, true);

    let (prog_line, prog_col) = match status {
        QuestStatus::ReadyToClaim => ("目标达成 · 可领取奖励！".to_string(), COL_GOLD),
        QuestStatus::Completed => (format!("{}（已完成）", objective_line(q, cur)), COL_GRAY),
        _ => (objective_line(q, cur), COL_GRAY),
    };
    let prog_fit = fit_text(d, &prog_line, max_w, s);
    d.text_scaled(&prog_fit, [text_x, r[1] + 14.0 * s], s, prog_col, false);

    let mut y = r[1] + 25.0 * s;
    for line in hint_lines {
        let lf = fit_text(d, line, max_w, s * 0.92);
        d.text_scaled(&lf, [text_x, y], s * 0.92, COL_GRAY, false);
        y += LINE_H * s;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::DrawContext;

    /// 最小测量桩：每个字符 6 GUI 像素宽；只用于纯排版测量。
    struct StubDraw;
    impl DrawContext for StubDraw {
        fn text_width(&self, text: &str) -> f32 {
            let mut n = 0usize;
            for _c in text.chars() {
                n += 1;
            }
            n as f32 * 6.0
        }
        fn size(&self) -> [f32; 2] {
            [555.0, 256.0]
        }
    }

    #[test]
    fn hud_stays_in_top_right_compact_corner_no_auto_shift() {
        // 手机屏 555x256：HUD 必须停在右上角原紧凑位置，不为 K 键/Back 自动下移。
        for scale in [1.0_f32, 1.22] {
            let r = hud_panel_rect(555.0, scale, 3);
            assert_eq!(r[1], HUD_TOP_Y, "HUD 面板 y 必须固定在原紧凑位置，不得自动下移");
            assert!(r[1] < 10.0, "顶部紧凑位置应贴近屏幕上缘");
            assert!(r[0] + r[2] <= 555.0 - HUD_RIGHT_MARGIN + 0.001, "右缘距屏右 8px");
            let s = hud_strip_rect(555.0, scale);
            assert_eq!(s[1], HUD_TOP_Y, "折叠徽章同样不得自动下移");
            assert!(s[0] + s[2] <= 555.0 - HUD_RIGHT_MARGIN + 0.001);
            // 行数越多面板越高（>= 基础高度）
            let r2 = hud_panel_rect(555.0, scale, 4);
            assert!(r2[3] > r[3]);
            // 面板与折叠徽章横向对齐（同一 x）
            assert_eq!(r[0], s[0]);
        }
        // 窄屏（320）时 x 仍 >= 4，不跑出左边
        let rn = hud_panel_rect(320.0, 1.22, 3);
        assert!(rn[0] >= 4.0);
    }

    #[test]
    fn hud_hint_prefers_short_hint_then_description() {
        let mut q = catalog().quests[0].clone();
        q.short_hint = "砍树去！".to_string();
        assert_eq!(hud_hint(&q), "砍树去！");
        q.short_hint = String::new();
        q.description = "第一行\n第二行".to_string();
        assert_eq!(hud_hint(&q), "第一行");
    }

    #[test]
    fn hud_wrap_never_exceeds_width_or_max_lines() {
        let stub = StubDraw;
        let long = "这是一段很长的提示，用来检验 HUD 第三行在手机上会自动换行且绝不越界也不超过两行，尾部超出时截断补两点。";
        let lines = wrap_lines(&stub, long, 120.0, 1.0, 2);
        assert!(lines.len() >= 1 && lines.len() <= 2);
        for l in &lines {
            assert!(stub.text_width(l) * 1.0 <= 120.0 + 0.001, "换行后每行不得越界");
        }
        // 大字模式缩小宽度后仍不越界
        let lines2 = wrap_lines(&stub, long, 120.0, 1.22, 2);
        for l in &lines2 {
            assert!(stub.text_width(l) * 1.22 <= 120.0 + 0.001, "大字模式每行不得越界");
        }
        // 短提示只有一行
        let one = wrap_lines(&stub, "短提示", 200.0, 1.0, 2);
        assert_eq!(one.len(), 1);
        // 只有 1 行时也必须不越界（放不下就截断）
        for w in [30.0_f32, 36.0, 40.0] {
            let tiny = wrap_lines(&stub, long, w, 1.0, 1);
            assert_eq!(tiny.len(), 1);
            assert!(stub.text_width(&tiny[0]) <= w + 0.001, "单行模式不得越界");
        }
        // 极窄宽度也给出 1 行且不越界
        let narrow = wrap_lines(&stub, long, 12.0, 1.0, 1);
        assert_eq!(narrow.len(), 1);
        assert!(stub.text_width(&narrow[0]) <= 12.0 + 0.001, "极窄时也不得越界");
        // 真实面板宽度下，每条内置任务的提示换行都不越界
        for scale in [1.0_f32, 1.22] {
            let max_w = (HUD_W * scale - 12.0 * scale).max(40.0);
            for q in &catalog().quests {
                let ls = wrap_lines(&stub, &hud_hint(q), max_w, scale, 2);
                assert!(ls.len() >= 1 && ls.len() <= 2, "第三行最多 2 行");
                for l in &ls {
                    assert!(stub.text_width(l) * scale <= max_w + 0.001, "HUD 正文不得越出面板");
                }
            }
        }
    }
}
