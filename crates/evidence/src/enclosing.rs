//! 근거 줄을 감싼 정의의 이름. 파서 없이 들여쓰기가 더 얕은 윗줄을 따라 올라가며 찾음.
//!
//! 근거 줄에 흔한 이름만 있어도 감싼 함수를 부르는 곳의 변경을 찾으려는 것

use crate::names_in;
use std::collections::BTreeSet;

/// 이름을 뽑는 줄의 길이 상한. 그보다 긴 줄은 정의로 보지 않음
const MAX_LINE: usize = 4096;

/// 뒤의 낱말이 함수 이름
const FUNCTION: &[&str] = &["def", "fn", "fun", "func", "function", "sub"];
/// 뒤의 낱말이 묶음의 이름
const CONTAINER: &[&str] = &[
    "class",
    "enum",
    "impl",
    "interface",
    "mod",
    "module",
    "namespace",
    "object",
    "record",
    "struct",
    "trait",
    "type",
];
/// 뒤의 낱말이 값의 이름. 안쪽의 지역 값은 같은 파일에서만 쓰여 보지 않음
const VALUE: &[&str] = &["const", "let", "static", "val", "var"];
/// 부르는 쪽에는 타입 이름으로 나타나는 함수. 묶음의 이름을 대신 봄
const CONSTRUCTOR: &[&str] = &[
    "__call__",
    "__init__",
    "__new__",
    "constructor",
    "default",
    "init",
    "initialize",
    "new",
];
/// 정의가 아닌 줄의 첫 낱말
const CONTROL: &[&str] = &[
    "case", "catch", "do", "elif", "else", "except", "finally", "for", "if", "loop", "match",
    "return", "select", "switch", "try", "when", "while", "with",
];

#[derive(Debug, Clone, Default)]
pub(crate) struct Enclosing {
    /// 감싼 함수의 이름. 함수가 없으면 감싼 묶음과 키의 이름
    pub names: BTreeSet<String>,
    /// 감싼 함수는 있는데 찾을 수 있는 이름이 하나도 없음
    pub unsearchable: bool,
}

impl Enclosing {
    pub(crate) fn add(&mut self, other: Enclosing) {
        self.names.extend(other.names);
        self.unsearchable |= other.unsearchable;
    }
}

enum Definition<'a> {
    Function(&'a str),
    Container(Vec<&'a str>),
    Other,
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// 글의 낱말과 그 시작 자리
fn words(s: &str) -> impl Iterator<Item = (usize, &str)> {
    s.split(move |c: char| !is_name_char(c))
        .filter(|w| !w.is_empty())
        .map(move |w| (w.as_ptr() as usize - s.as_ptr() as usize, w))
}

/// 여는 괄호로 시작하는 글에서 짝이 맞는 닫는 괄호 뒤. 줄에 짝이 없으면 `None`
fn after_parens(s: &str) -> Option<&str> {
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(&s[i + 1..]);
                }
            }
            _ => {}
        }
    }
    None
}

/// `=`나 `:` 뒤가 함수의 모양
fn is_lambda(rhs: &str) -> bool {
    let rhs = rhs.trim_start();
    let after_word = rhs.trim_start_matches(is_name_char).trim_start();
    rhs.starts_with(['(', '|'])
        || words(rhs)
            .next()
            .is_some_and(|(at, w)| at == 0 && matches!(w, "async" | "function" | "move"))
        || after_word.starts_with("=>")
}

fn classify(line: &str, top: bool) -> Definition<'_> {
    let visible = line.starts_with("pub");
    // `pub(crate)`의 괄호는 매개변수가 아님
    let line = match line.strip_prefix("pub") {
        Some(rest) if rest.starts_with('(') => after_parens(rest).unwrap_or("").trim_start(),
        _ => line,
    };
    let head = line
        .find(['(', '=', '"', '\'', '`', '{'])
        .unwrap_or(line.len());
    // Go의 `func (s *Server) handle(`은 괄호 뒤에 이름이 있음
    let receiver = line.starts_with("func (");
    let all: Vec<(usize, &str)> = words(line).take(16).collect();
    if all.first().is_some_and(|(_, w)| CONTROL.contains(w)) {
        return Definition::Other;
    }
    for (i, &(at, word)) in all.iter().enumerate() {
        if at > head {
            break;
        }
        if FUNCTION.contains(&word) {
            let mut rest = line[at + word.len()..].trim_start().trim_start_matches('*');
            if receiver {
                rest = after_parens(rest.trim_start()).unwrap_or("");
            }
            let rest = rest.trim_start();
            if let Some((0, mut name)) = words(rest).next() {
                // `M.retry`, `String.retry`처럼 점으로 이었으면 마지막이 이름
                let mut end = name.len();
                while let Some((0, next)) = rest[end..]
                    .strip_prefix(['.', ':'])
                    .and_then(|r| words(r).next())
                {
                    end += 1 + next.len();
                    name = next;
                }
                return Definition::Function(name);
            }
        }
        if CONTAINER.contains(&word) {
            let mut names = Vec::new();
            let tail = &line[at + word.len()..];
            for (start, name) in words(tail) {
                // 제네릭 인자 안의 이름은 뺌
                let before = &tail[..start];
                if before.matches('<').count() <= before.matches('>').count()
                    && !matches!(name, "for" | "where" | "extends" | "implements")
                {
                    names.push(name);
                }
                if names.len() == 3 {
                    break;
                }
            }
            if !names.is_empty() {
                return Definition::Container(names);
            }
        }
        if VALUE.contains(&word)
            && let Some(&(_, name)) = all.get(i + 1)
            && !matches!(name, "fn" | "mut" | "fun")
        {
            let rhs = line.split_once('=').map(|(_, r)| r);
            if rhs.is_some_and(is_lambda) {
                return Definition::Function(name);
            }
            let public = visible || all.iter().any(|(_, w)| *w == "export");
            return if top || public {
                Definition::Container(vec![name])
            } else {
                Definition::Other
            };
        }
    }

    // `name: …`, `"name": …`, `name = …`
    let key = line.trim_start_matches(['"', '\'', '[', '-', ' ']);
    if let Some((0, name)) = words(key).next() {
        let rest = key[name.len()..]
            .trim_start_matches(['"', '\'', ']', '?'])
            .trim_start();
        let rhs = rest
            .strip_prefix(':')
            .filter(|r| !r.starts_with(':'))
            .or_else(|| {
                rest.strip_prefix('=')
                    .filter(|r| !r.starts_with(['=', '>']))
            });
        if let Some(rhs) = rhs {
            return if is_lambda(rhs) {
                Definition::Function(name)
            } else {
                Definition::Container(vec![name])
            };
        }
    }

    // `name(…) {`, `int[] name(…)`, 여러 줄 서명의 `name(`
    let Some(open) = line.find('(') else {
        return Definition::Other;
    };
    let mut before = &line[..open];
    if before.ends_with('>') {
        before = before.rfind('<').map_or(before, |i| &before[..i]);
    }
    let name = before
        .rsplit(|c: char| !is_name_char(c))
        .next()
        .unwrap_or_default();
    if name.is_empty() || before[..before.len() - name.len()].ends_with('.') {
        return Definition::Other;
    }
    let defines = match after_parens(&line[open..]) {
        None => line.ends_with('('),
        Some(rest) => {
            let rest = rest.trim();
            (rest.ends_with('{') && !rest.contains("=>"))
                || rest.starts_with([':', '-'])
                // 중괄호를 다음 줄에 두는 방식. 반환형과 이름이 있어야 함
                || (rest.is_empty() && words(before).nth(1).is_some())
        }
    };
    if defines {
        Definition::Function(name)
    } else {
        Definition::Other
    }
}

fn indent(line: &[u8]) -> usize {
    line.iter()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count()
}

/// `lines[first..=last]`(0부터)를 감싼 정의
pub(crate) fn enclosing(lines: &[&[u8]], first: usize, last: usize) -> Enclosing {
    let mut out = Enclosing::default();
    let Some(mut level) = lines
        .get(first..=last)
        .into_iter()
        .flatten()
        .filter(|l| !l.is_empty())
        .map(|l| indent(l))
        .min()
    else {
        return out;
    };
    let mut functions = Vec::new();
    let mut containers = Vec::new();
    for line in lines[..first].iter().rev() {
        if level == 0 {
            break;
        }
        let depth = indent(line);
        if line.len() == depth || depth >= level {
            continue;
        }
        let text = String::from_utf8_lossy(&line[depth..line.len().min(depth + MAX_LINE)]);
        if ["//", "/*", "*", "#", "--"]
            .iter()
            .any(|p| text.starts_with(p))
        {
            continue;
        }
        // `) -> u32 {`, `} else {`, 따로 둔 `{`는 같은 깊이의 윗줄에서 시작한 것
        if text.starts_with([')', ']', '}', '{']) {
            level = depth + 1;
            continue;
        }
        level = depth;
        match classify(&text, depth == 0) {
            // 프로그램의 시작점은 다른 곳에서 부르지 않음
            Definition::Function("main") => {}
            Definition::Function(name) => functions.push(name.to_owned()),
            Definition::Container(names) => {
                containers.extend(names.into_iter().map(str::to_owned));
            }
            Definition::Other => {}
        }
    }
    let searchable = |name: &String| !names_in(name).is_empty();
    let callable = |name: &String| searchable(name) && !CONSTRUCTOR.contains(&name.as_str());
    let found = !functions.is_empty();
    let mut names: BTreeSet<String> = functions.into_iter().filter(callable).collect();
    if names.is_empty() {
        names = containers.into_iter().filter(&searchable).collect();
    }
    out.unsearchable = found && names.is_empty();
    out.names = names;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 마지막 줄을 근거로 삼았을 때 감싼 이름
    fn of(source: &str) -> Vec<String> {
        let lines: Vec<&[u8]> = source.lines().map(str::as_bytes).collect();
        let last = lines.len() - 1;
        enclosing(&lines, last, last).names.into_iter().collect()
    }

    #[test]
    fn the_function_around_a_line_is_named() {
        for (source, want) in [
            ("pub fn retry_delay() -> Duration {\n    x", "retry_delay"),
            (
                "    pub(crate) async fn wait<T>(\n        a: T,\n    ) -> u32 {\n        x",
                "wait",
            ),
            (
                "func (s *Server) Handle(r Request) error {\n\tif r.ok {\n\t\tx",
                "Handle",
            ),
            ("def delay(n):\n    # 설명\n    x", "delay"),
            (
                "export async function load() {\n  try {\n  } catch {\n    x",
                "load",
            ),
            ("export const delay = async (n) => {\n  x", "delay"),
            ("const a = {\n  backoff: (n) => {\n    x", "backoff"),
            (
                "class A {\n  private next(n: number): number {\n    x",
                "next",
            ),
            (
                "public class A {\n    public int retries()\n    {\n        x",
                "retries",
            ),
            ("retry() {\n  x", "retry"),
            ("def 대기시간():\n    x", "대기시간"),
            ("function M.delay(n)\n  x", "delay"),
        ] {
            assert_eq!(of(source), [want], "{source}");
        }
    }

    #[test]
    fn a_call_around_a_line_is_not_a_function() {
        for source in [
            "describe('a', () => {\n  x",
            "items.forEach((item) => {\n  x",
            "if (ready(a)) {\n  x",
            "fn main() {\n    x",
        ] {
            assert!(of(source).is_empty(), "{source}");
        }
    }

    #[test]
    fn without_a_function_the_keys_and_types_are_named() {
        assert_eq!(of("server:\n  retry:\n    max: 3"), ["retry", "server"]);
        assert_eq!(of("pub struct Config {\n    x"), ["Config"]);
        assert_eq!(of("const TIMEOUT: Duration =\n    x"), ["TIMEOUT"]);
        // 부르는 쪽에 타입 이름으로 나타나는 함수는 타입 이름을 대신 봄
        for source in [
            "impl Client {\n    pub fn new() -> Self {\n        x",
            "class Client:\n    def __init__(self):\n        x",
            "class Client {\n  constructor() {\n    x",
        ] {
            assert_eq!(of(source), ["Client"], "{source}");
        }
    }

    #[test]
    fn a_function_without_a_searchable_name_is_reported() {
        let lines: Vec<&[u8]> = vec![b"def ok():", b"    x"];
        let got = enclosing(&lines, 1, 1);
        assert!(got.names.is_empty() && got.unsearchable);
    }
}
