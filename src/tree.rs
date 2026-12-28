//! 节点树布局纯逻辑：位置解析、FTB 式分支泳道 + 前置深度分列、优先级排布、
//! 跨分类 / 跨分支 / 可选支线连线标记与内容包围盒。
//! 不依赖任何 Host 类型，便于单元测试。

use crate::engine;
use crate::quest::{find_quest, lane_of, QuestDef};
use crate::state::PlayerQuestState;

pub const NODE_W: f32 = 176.0;
pub const NODE_H: f32 = 84.0;
pub const COL_STEP: f32 = 220.0;
pub const ROW_STEP: f32 = 108.0;
/// 分支泳道之间的竖向间隙（泳道高度 = NODE_H + LANE_GAP）。
pub const LANE_GAP: f32 = 12.0;
/// 布局左上留白。
pub const MARGIN: f32 = 40.0;

#[derive(Clone, Debug, PartialEq)]
pub struct TreeNodeGeom {
    pub qi: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl TreeNodeGeom {
}

#[derive(Clone, Debug, PartialEq)]
pub struct TreeEdge {
    /// 前置任务下标
    pub from_qi: usize,
    /// 目标任务下标
    pub to_qi: usize,
    /// 前置是否已满足（前置任务已完成）
    pub satisfied: bool,
    /// 是否跨分类前置
    pub cross_category: bool,
    /// 两端是否都在当前筛选视图内（只有两端都可见才直接画线）
    pub visible: bool,
    /// 目标任务属于可选支线（`optional=true`）→ 连线用虚线/淡色
    pub optional: bool,
    /// 两端分支不同（例如主线 / 战斗支线汇合到 merge 分支）
    pub cross_branch: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeLayout {
    pub nodes: Vec<TreeNodeGeom>,
    pub edges: Vec<TreeEdge>,
}

/// 计算某任务的前置深度（最长前置链层数；有环时做防死循环截断）。
pub fn depth_of(quests: &[QuestDef], qi: usize) -> i32 {
    fn rec(quests: &[QuestDef], qi: usize, visiting: &mut Vec<usize>) -> i32 {
        if visiting.contains(&qi) || visiting.len() > quests.len() {
            return 0;
        }
        visiting.push(qi);
        let mut d = 0;
        if let Some(q) = quests.get(qi) {
            for r in q.requires {
                if let Some(rqi) = find_quest(quests, r) {
                    if rqi != qi {
                        d = d.max(rec(quests, rqi, visiting) + 1);
                    }
                }
            }
        }
        visiting.pop();
        d
    }
    rec(quests, qi, &mut Vec::new())
}

fn in_category(q: &QuestDef, cat_filter: Option<&str>) -> bool {
    match cat_filter {
        Some(c) if !c.is_empty() && c != "all" => engine::category_of(q) == c,
        _ => true,
    }
}

/// 泳道顺序（决定从上到下的行）：main 最上，其次 combat / explore，最后 merge 与其他分支，
/// 其他分支按名字字典序排布以保证确定性。
pub fn lane_rank(lane: &str) -> i32 {
    match lane {
        "main" => 0,
        "combat" => 1,
        "explore" => 2,
        "merge" => 3,
        "" => 4,
        _ => 5,
    }
}

fn lane_base_y(rank: usize) -> f32 {
    MARGIN + rank as f32 * (NODE_H + LANE_GAP)
}

/// 计算节点树布局：
/// - 有显式 `pos` 的节点原样使用（向后兼容旧 JSON 的 position 字段）；
/// - 其余节点按「分支泳道（`quest::lane_of`）+ 全局前置深度分列（`col = depth`）」排布：
///   `x = MARGIN + depth * COL_STEP`，`y = MARGIN + lane * (NODE_H + LANE_GAP)`；
///   同一 (深度, 泳道) 内按 `priority` 降序、`order`、定义顺序排列，冲突时按 `ROW_STEP` 下移避让；
/// - 当筛选到某个分类时只输出该分类节点，同列/同泳道内仍紧凑排布不重叠。
pub fn layout_tree_in(quests: &[QuestDef], cat_filter: Option<&str>) -> TreeLayout {
    let depths: Vec<i32> = (0..quests.len()).map(|qi| depth_of(quests, qi)).collect();

    let mut nodes: Vec<TreeNodeGeom> = Vec::new();

    // 1) 显式 pos 的节点原样放置
    for (qi, q) in quests.iter().enumerate() {
        if let Some((px, py)) = q.pos {
            if in_category(q, cat_filter) {
                nodes.push(TreeNodeGeom { qi, x: px as f32, y: py as f32, w: NODE_W, h: NODE_H });
            }
        }
    }

    // 2) 自动节点：先确定泳道表（确定性顺序），再按 (depth, lane) 分组
    let mut lanes: Vec<String> = Vec::new();
    for q in quests.iter() {
        if q.pos.is_none() && in_category(q, cat_filter) {
            let l = lane_of(q);
            if !lanes.iter().any(|x| x == l) {
                lanes.push(l.to_string());
            }
        }
    }
    lanes.sort_by(|a, b| (lane_rank(a), a.as_str()).cmp(&(lane_rank(b), b.as_str())));

    let mut groups: Vec<(i32, usize, Vec<usize>)> = Vec::new();
    for (qi, q) in quests.iter().enumerate() {
        if q.pos.is_some() || !in_category(q, cat_filter) {
            continue;
        }
        let d = depths[qi].max(0);
        let li = lanes.iter().position(|l| l == lane_of(q)).unwrap_or(0);
        match groups.iter_mut().find(|(gd, gl, _)| *gd == d && *gl == li) {
            Some((_, _, list)) => list.push(qi),
            None => groups.push((d, li, vec![qi])),
        }
    }
    for (_, _, list) in &mut groups {
        list.sort_by_key(|&qi| (-quests[qi].priority, quests[qi].order, qi));
    }
    groups.sort_by_key(|(d, l, _)| (*d, *l));

    for (d, li, list) in &groups {
        let start_x = MARGIN + (*d as f32) * COL_STEP;
        let mut cursor_y = lane_base_y(*li);
        for &qi in list {
            let mut y = cursor_y;
            loop {
                let clash = nodes.iter().any(|n| {
                    (n.x - start_x).abs() < (NODE_W - 8.0)
                        && (n.y - y).abs() < (NODE_H + 6.0)
                });
                if !clash {
                    break;
                }
                y += ROW_STEP;
            }
            cursor_y = y + ROW_STEP;
            nodes.push(TreeNodeGeom { qi, x: start_x, y, w: NODE_W, h: NODE_H });
        }
    }

    nodes.sort_by_key(|n| n.qi);

    // 3) 边：对所有任务的 requires 计算（含跨分类 / 跨分支 / 可选支线标记）
    let mut edges = Vec::new();
    for (to_qi, q) in quests.iter().enumerate() {
        for req in q.requires {
            let Some(from_qi) = find_quest(quests, req) else { continue };
            if from_qi == to_qi {
                continue;
            }
            let satisfied = false; // 纯布局层不填状态，由 `with_status` 填
            let cross_category = engine::category_of(&quests[from_qi]) != engine::category_of(q);
            let cross_branch = quests[from_qi].branch != q.branch;
            edges.push(TreeEdge {
                from_qi,
                to_qi,
                satisfied,
                cross_category,
                visible: false,
                optional: q.optional,
                cross_branch,
            });
        }
    }

    TreeLayout { nodes, edges }
}

impl TreeLayout {
    pub fn with_status(mut self, st: &PlayerQuestState) -> Self {
        let present: Vec<usize> = self.nodes.iter().map(|n| n.qi).collect();
        for e in &mut self.edges {
            e.satisfied = st.is_done(e.from_qi);
            e.visible = present.contains(&e.from_qi) && present.contains(&e.to_qi);
        }
        self
    }

    pub fn node(&self, qi: usize) -> Option<&TreeNodeGeom> {
        self.nodes.iter().find(|n| n.qi == qi)
    }

    /// 内容世界包围盒（含右下留白，最小 300×300），用于平移边界 clamp。
    pub fn content_size(&self) -> [f32; 2] {
        let mut w = 0.0f32;
        let mut h = 0.0f32;
        for n in &self.nodes {
            w = w.max(n.x + n.w);
            h = h.max(n.y + n.h);
        }
        [(w + 80.0).max(300.0), (h + 80.0).max(300.0)]
    }

    /// 只保留与视口矩形（屏幕逻辑像素）相交的节点（世界→屏幕变换后的矩形）。
    pub fn visible_nodes<'a>(&'a self, pan: (f32, f32), zoom: f32, origin: [f32; 2], view: [f32; 4]) -> Vec<&'a TreeNodeGeom> {
        self.nodes
            .iter()
            .filter(|n| {
                let sx = origin[0] + pan.0 + n.x * zoom;
                let sy = origin[1] + pan.1 + n.y * zoom;
                let sw = n.w * zoom;
                let sh = n.h * zoom;
                rects_overlap([sx, sy, sw, sh], view)
            })
            .collect()
    }
}

fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}
