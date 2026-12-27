//! 节点树布局纯逻辑：位置解析、前置深度自动分列、优先级排布、跨分类连线标记。
//! 不依赖任何 Host 类型，便于单元测试。

use crate::engine;
use crate::quest::{find_quest, QuestDef};
use crate::state::PlayerQuestState;

pub const NODE_W: f32 = 176.0;
pub const NODE_H: f32 = 84.0;
pub const COL_STEP: f32 = 220.0;
pub const ROW_STEP: f32 = 108.0;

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

/// 计算节点树布局：
/// - 有显式 `pos` 的节点使用 `pos`；
/// - 无 `pos` 的节点按全局前置深度分列（`col = depth`），同一列内按 `priority` 降序、`order`、定义顺序排布；
/// - 当筛选到某个分类时，只输出该分类的节点；同一列的行号按当前可见节点紧凑排列避免空洞。
pub fn layout_tree_in(quests: &[QuestDef], cat_filter: Option<&str>) -> TreeLayout {
    let depths: Vec<i32> = (0..quests.len()).map(|qi| depth_of(quests, qi)).collect();

    // 自动布局节点的列分配（按深度列，再按优先级/顺序排序行）
    let mut columns: Vec<(i32, Vec<usize>)> = Vec::new();
    for (qi, q) in quests.iter().enumerate() {
        if q.pos.is_some() || !in_category(q, cat_filter) {
            continue;
        }
        let d = depths[qi].max(0);
        match columns.iter_mut().find(|(col, _)| *col == d) {
            Some((_, list)) => list.push(qi),
            None => columns.push((d, vec![qi])),
        }
    }
    for (_, list) in &mut columns {
        list.sort_by_key(|&qi| (-quests[qi].priority, quests[qi].order, qi));
    }
    columns.sort_by_key(|(d, _)| *d);

    // 计算自动布局的位置表：每个深度列的起始 x 避开同深度的显式节点（简单偏移到显式列最大值右侧或自身深度列）
    // 为保证确定性与可预期，自动列坐标直接用 x = 40 + d * COL_STEP，若该列已有显式节点则向右顺延半个列宽避开重叠。
    let mut explicit_by_col: Vec<(i32, f32, f32)> = Vec::new();
    for (qi, q) in quests.iter().enumerate() {
        if let Some((px, py)) = q.pos {
            if in_category(q, cat_filter) {
                explicit_by_col.push((depths[qi], px as f32, py as f32));
            }
        }
    }

    let mut nodes: Vec<TreeNodeGeom> = Vec::new();

    for (qi, q) in quests.iter().enumerate() {
        if let Some((px, py)) = q.pos {
            if in_category(q, cat_filter) {
                nodes.push(TreeNodeGeom { qi, x: px as f32, y: py as f32, w: NODE_W, h: NODE_H });
            }
        }
    }

    for (d, list) in &columns {
        let base_x = 40.0 + (*d as f32) * COL_STEP;
        // 若该深度列已有显式节点占据左半部分，自动节点从显式最大 x + NODE_W + 40 开始，避免完全重叠
        let max_explicit_x = explicit_by_col
            .iter()
            .filter(|(ed, _, _)| ed == d)
            .map(|(_, x, _)| *x)
            .fold(None::<f32>, |acc, x| Some(acc.map(|a| a.max(x)).unwrap_or(x)));
        let start_x = match max_explicit_x {
            Some(mx) => (base_x).max(mx + NODE_W + 44.0),
            None => base_x,
        };
        // 同列内尽量错开显式节点的 y：用一个简单递增游标找第一个与已有显式/已放置节点不重叠的 y
        let mut cursor_y = 40.0f32;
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

    // 边：对所有任务的 requires 计算（含跨分类标记）
    let mut edges = Vec::new();
    for (to_qi, q) in quests.iter().enumerate() {
        for req in q.requires {
            let Some(from_qi) = find_quest(quests, req) else { continue };
            if from_qi == to_qi {
                continue;
            }
            let satisfied = false; // 纯布局层不填状态，由 `with_status` 填
            let cross_category = engine::category_of(&quests[from_qi]) != engine::category_of(q);
            edges.push(TreeEdge { from_qi, to_qi, satisfied, cross_category, visible: false });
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
