//! 简化版 lane 布局：每行只描述本行内要画的线段，渲染时逐行独立绘制，
//! 正好适配虚拟列表（只画可见行，不需要全局路径）。

use git2::Oid;

use crate::repo::CommitRow;

/// 线段在行内的上半截还是下半截
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Half {
    /// 从行顶到节点所在的行中线
    Top,
    /// 从行中线到行底
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub from: u16,
    pub to: u16,
    pub half: Half,
    /// 取色用的 lane 编号
    pub color: u16,
}

#[derive(Debug, Clone, Default)]
pub struct GraphRow {
    /// 节点所在 lane
    pub node: u16,
    pub segments: Vec<Segment>,
    /// 本行涉及的最大 lane 数，用来定图形列宽
    pub width: u16,
}

pub fn layout(commits: &[CommitRow]) -> Vec<GraphRow> {
    let mut lanes: Vec<Option<Oid>> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());

    for c in commits {
        let before = lanes.clone();
        let hits: Vec<usize> = (0..lanes.len())
            .filter(|&i| lanes[i] == Some(c.id))
            .collect();
        let col = match hits.first() {
            Some(&i) => i,
            None => free_slot(&mut lanes, usize::MAX),
        };

        let mut segments = Vec::new();
        for (i, slot) in before.iter().enumerate() {
            if let Some(oid) = slot {
                let to = if *oid == c.id { col } else { i };
                segments.push(Segment {
                    from: i as u16,
                    to: to as u16,
                    half: Half::Top,
                    color: i as u16,
                });
            }
        }

        // 多条 lane 都等着本提交（分支在这里分叉出去）：除了节点所在 lane，其余释放
        for &i in hits.iter().skip(1) {
            lanes[i] = None;
        }
        lanes[col] = c.parents.first().copied();

        let mut targets = Vec::new();
        for p in c.parents.iter().skip(1) {
            let j = match lanes.iter().position(|s| *s == Some(*p)) {
                Some(j) => j,
                None => {
                    let j = free_slot(&mut lanes, col);
                    lanes[j] = Some(*p);
                    j
                }
            };
            targets.push(j);
        }

        for (i, slot) in lanes.iter().enumerate() {
            if slot.is_none() {
                continue;
            }
            if i == col || before.get(i).copied().flatten().is_some_and(|o| o != c.id) {
                // 节点继续往下，或与本提交无关的直通线
                segments.push(Segment {
                    from: i as u16,
                    to: i as u16,
                    half: Half::Bottom,
                    color: i as u16,
                });
            }
        }
        for &j in &targets {
            segments.push(Segment {
                from: col as u16,
                to: j as u16,
                half: Half::Bottom,
                color: j as u16,
            });
        }

        while lanes.last() == Some(&None) {
            lanes.pop();
        }
        let width = before.len().max(lanes.len()).max(col + 1) as u16;
        rows.push(GraphRow {
            node: col as u16,
            segments,
            width,
        });
    }
    rows
}

/// 找一个空 lane（跳过 `except`），没有就追加
fn free_slot(lanes: &mut Vec<Option<Oid>>, except: usize) -> usize {
    match lanes
        .iter()
        .enumerate()
        .position(|(i, s)| s.is_none() && i != except)
    {
        Some(i) => i,
        None => {
            lanes.push(None);
            lanes.len() - 1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(n: u8) -> Oid {
        Oid::from_bytes(&[n; 20]).unwrap()
    }

    fn commit(n: u8, parents: &[u8]) -> CommitRow {
        CommitRow {
            id: oid(n),
            short: String::new(),
            summary: String::new(),
            author: String::new(),
            time: 0,
            date: String::new(),
            parents: parents.iter().map(|&p| oid(p)).collect(),
            refs: Vec::new(),
        }
    }

    #[test]
    fn linear_history_stays_in_lane_zero() {
        let rows = layout(&[commit(3, &[2]), commit(2, &[1]), commit(1, &[])]);
        assert!(rows.iter().all(|r| r.node == 0));
        // 第一行没有上半截，只有往下的线
        assert_eq!(
            rows[0].segments,
            vec![Segment {
                from: 0,
                to: 0,
                half: Half::Bottom,
                color: 0
            }]
        );
        // 根提交只有上半截
        assert_eq!(
            rows[2].segments,
            vec![Segment {
                from: 0,
                to: 0,
                half: Half::Top,
                color: 0
            }]
        );
    }

    #[test]
    fn merge_opens_second_lane_and_branch_point_closes_it() {
        // 4 = merge(3, 2)；3 和 2 都基于 1
        let rows = layout(&[
            commit(4, &[3, 2]),
            commit(3, &[1]),
            commit(2, &[1]),
            commit(1, &[]),
        ]);
        assert_eq!(rows[0].node, 0);
        assert!(rows[0].segments.contains(&Segment {
            from: 0,
            to: 1,
            half: Half::Bottom,
            color: 1
        }));
        assert_eq!(rows[2].node, 1, "第二个父提交落在 lane 1");
        // 分叉点：lane 0 和 lane 1 都等着 1，收拢到 lane 0
        assert_eq!(rows[3].node, 0);
        assert!(rows[3].segments.contains(&Segment {
            from: 1,
            to: 0,
            half: Half::Top,
            color: 1
        }));
        assert_eq!(rows[3].width, 2);
    }

    #[test]
    fn empty_input_gives_empty_layout() {
        assert!(layout(&[]).is_empty());
    }
}
