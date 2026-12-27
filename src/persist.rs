//! `PlayerQuestState` ↔ 紧凑字节流编解码（NBT 只包一层 ByteArray + tracked Int）。

use crate::state::{PlayerQuestState, QuestProgress};

pub const FORMAT_VERSION: i32 = 1;

pub fn encode_bytes(st: &PlayerQuestState) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + st.progress.len() * 16);
    out.extend_from_slice(&(st.done.len() as u16).to_le_bytes());
    for &w in &st.done {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out.extend_from_slice(&(st.progress.len() as u16).to_le_bytes());
    for p in &st.progress {
        out.extend_from_slice(&p.quest.to_le_bytes());
        out.push(p.counts.len().min(255) as u8);
        for &c in p.counts.iter().take(255) {
            out.extend_from_slice(&c.to_le_bytes());
        }
    }
    out
}

pub fn decode_bytes(bytes: &[u8], tracked: u16) -> Option<PlayerQuestState> {
    if bytes.len() < 2 {
        return None;
    }
    let mut pos = 0usize;
    let take_u16 = |pos: &mut usize| -> Option<u16> {
        if *pos + 2 > bytes.len() {
            return None;
        }
        let v = u16::from_le_bytes([bytes[*pos], bytes[*pos + 1]]);
        *pos += 2;
        Some(v)
    };
    let take_u32 = |pos: &mut usize| -> Option<u32> {
        if *pos + 4 > bytes.len() {
            return None;
        }
        let v = u32::from_le_bytes([bytes[*pos], bytes[*pos + 1], bytes[*pos + 2], bytes[*pos + 3]]);
        *pos += 4;
        Some(v)
    };
    let words = take_u16(&mut pos)? as usize;
    if words > 4096 {
        return None;
    }
    let mut done = Vec::with_capacity(words);
    for _ in 0..words {
        done.push(take_u32(&mut pos)?);
    }
    let n_prog = take_u16(&mut pos)? as usize;
    if n_prog > 4096 {
        return None;
    }
    let mut progress = Vec::with_capacity(n_prog);
    for _ in 0..n_prog {
        let quest = take_u16(&mut pos)?;
        let n = *bytes.get(pos)? as usize;
        pos += 1;
        let mut counts = Vec::with_capacity(n);
        for _ in 0..n {
            counts.push(take_u32(&mut pos)?);
        }
        progress.push(QuestProgress { quest, counts });
    }
    Some(PlayerQuestState { tracked, done, progress })
}
