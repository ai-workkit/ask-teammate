//! 글 안에 든 이름 여럿을 한 번 훑어 찾음(Aho–Corasick). 글의 길이와 찾은 수에 비례함

use std::collections::{BTreeMap, VecDeque};

#[derive(Default)]
struct Node<'a> {
    next: BTreeMap<char, usize>,
    /// 여기서 더 잇지 못할 때 가는, 가장 긴 진접미사의 자리
    fail: usize,
    /// 여기서 끝나는 이름
    name: Option<&'a str>,
    /// `fail`을 따라 처음 만나는, 이름이 끝나는 자리. 없으면 0
    link: usize,
    /// 마지막으로 지나간 훑기의 번호
    seen: usize,
}

pub(crate) struct Matcher<'a> {
    nodes: Vec<Node<'a>>,
    round: usize,
}

impl<'a> Matcher<'a> {
    pub(crate) fn new(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut nodes = vec![Node::default()];
        for name in names {
            let mut at = 0;
            for c in name.chars() {
                at = match nodes[at].next.get(&c) {
                    Some(&next) => next,
                    None => {
                        let next = nodes.len();
                        nodes.push(Node::default());
                        nodes[at].next.insert(c, next);
                        next
                    }
                };
            }
            if at != 0 {
                nodes[at].name = Some(name);
            }
        }
        // 얕은 자리부터 `fail`과 `link`를 이음
        let mut queue: VecDeque<usize> = nodes[0].next.values().copied().collect();
        while let Some(at) = queue.pop_front() {
            let children: Vec<(char, usize)> =
                nodes[at].next.iter().map(|(c, n)| (*c, *n)).collect();
            for (c, child) in children {
                let mut back = nodes[at].fail;
                let fail = loop {
                    if let Some(&next) = nodes[back].next.get(&c) {
                        break next;
                    }
                    if back == 0 {
                        break 0;
                    }
                    back = nodes[back].fail;
                };
                nodes[child].fail = fail;
                nodes[child].link = if nodes[fail].name.is_some() {
                    fail
                } else {
                    nodes[fail].link
                };
                queue.push_back(child);
            }
        }
        Self { nodes, round: 0 }
    }

    /// `text`에 든 이름마다 `hit`을 한 번 부름. `work`에는 읽은 만큼과 넘긴 이름의 길이를 알림
    pub(crate) fn find<E>(
        &mut self,
        text: &str,
        mut work: impl FnMut(usize) -> Result<(), E>,
        mut hit: impl FnMut(&'a str),
    ) -> Result<(), E> {
        if self.nodes.len() == 1 {
            return Ok(());
        }
        self.round += 1;
        let mut state = 0;
        for c in text.chars() {
            work(c.len_utf8())?;
            loop {
                if let Some(&next) = self.nodes[state].next.get(&c) {
                    state = next;
                    break;
                }
                if state == 0 {
                    break;
                }
                state = self.nodes[state].fail;
            }
            // 이번에 지나간 자리 뒤의 이름은 이미 넘겼음
            let mut at = state;
            while at != 0 && self.nodes[at].seen != self.round {
                self.nodes[at].seen = self.round;
                if let Some(name) = self.nodes[at].name {
                    work(name.len())?;
                    hit(name);
                }
                at = self.nodes[at].link;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found<'a>(matcher: &mut Matcher<'a>, text: &str) -> Vec<&'a str> {
        let mut out = Vec::new();
        matcher
            .find::<()>(text, |_| Ok(()), |n| out.push(n))
            .unwrap();
        out.sort_unstable();
        out
    }

    /// 겹치고 서로 안에 든 이름을 빠짐없이, 한 번씩 넘김
    #[test]
    fn it_finds_what_contains_finds() {
        let names = [
            "ab",
            "abab",
            "bab",
            "b",
            "bc",
            "cab",
            "가나",
            "나다라",
            "다",
        ];
        let mut matcher = Matcher::new(names);
        for text in [
            "",
            "a",
            "ababab",
            "xabcabx",
            "cababc",
            "가나다라가나",
            "나다",
        ] {
            let mut want: Vec<&str> = names.into_iter().filter(|n| text.contains(n)).collect();
            want.sort_unstable();
            assert_eq!(found(&mut matcher, text), want, "{text}");
        }
    }

    #[test]
    fn a_failing_work_report_stops_the_scan() {
        let mut matcher = Matcher::new(["a"]);
        let mut left = 3;
        let got = matcher.find(
            "bbbbbbbbbb",
            |_| {
                left -= 1;
                if left == 0 { Err("그만") } else { Ok(()) }
            },
            |_| {},
        );
        assert_eq!(got, Err("그만"));
    }
}
