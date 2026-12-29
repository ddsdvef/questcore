//! 任务书屏幕渲染（Phase 1：最小开屏验证页；Phase 2 在 Phase 1 编译测试通过后替换为完整触屏 UI）。
//! 注意：不在此处绘制原生背景矩形，直接用半透明底盖住整个窗口。

use mod_api::{ClientHost, DrawContext, Text};

use crate::progress::{QuestProgress, QuestStatus, current_count, status_of};
use crate::quest_def::catalog;

pub fn draw_screen(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2], st: Option<&QuestProgress>) {
    let [sw, sh] = d.size();
    let _ = mouse;
    d.fill([0.0, 0.0, sw, sh], 0xD0101218);
    let cx = (sw - 320.0).max(0.0) * 0.5;
    let cy = (sh - 200.0).max(0.0) * 0.5;
    d.fill([cx, cy, 320.0, 200.0], 0xFF1E2430);
    d.fill([cx, cy, 320.0, 2.0], 0xFFE0B84C);
    d.text("任务书 QuestCore（Phase 1 骨架已就绪）", [cx + 12.0, cy + 12.0], 0xFFFFFFFF, true);
    d.text("按 Esc 关闭。Phase 2 触屏列表与领奖界面将在 Phase 1 编译测试通过后加入。", [cx + 12.0, cy + 30.0], 0xFFAAAAAA, false);
    let _ = host.translate("questcore.setting.hud_shown");

    match st {
        Some(st) => {
            let mut y = cy + 54.0;
            for q in &catalog().quests {
                let qi = catalog().find(&q.id).unwrap_or(0);
                let cur = current_count(st, q);
                let st_label = status_of(st, &catalog().quests, qi).label();
                let _ = Text::literal(st_label);
                d.text(
                    &format!("{}  {cur}/{}  [{}]", q.title, q.objective.count, status_short(status_of(st, &catalog().quests, qi))),
                    [cx + 12.0, y],
                    0xFFE8E8E8,
                    false,
                );
                y += 16.0;
            }
        }
        None => {
            d.text("正在同步任务进度...", [cx + 12.0, cy + 60.0], 0xFFFFD866, false);
        }
    }
}

fn status_short(s: QuestStatus) -> &'static str {
    match s {
        QuestStatus::Locked => "未解锁",
        QuestStatus::InProgress => "进行中",
        QuestStatus::ReadyToClaim => "可领取",
        QuestStatus::Completed => "已完成",
    }
}
