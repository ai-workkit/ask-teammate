//! 글에서 비밀값을 가림. 파일, 환경 변수, 소켓을 모름.
//!
//! 두 층임. 아는 값은 값으로 찾아 `***`로 바꾸고, 모르는 값은 모양으로 찾아 `[가림:종류]`로
//! 바꿈(`shapes`). 값의 일부, 길이는 남기지 않음.
//!
//! software-factory의 `redact` 크레이트를 옮겨 온 것. 가리지 못하는 것은 `docs/10-가림.md`에 적음.

mod hidden;
mod pii;
mod shapes;

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::ops::Range;

/// 아는 비밀값 자리에 넣는 글
const REDACTED: &str = "***";

/// 비밀값으로 치는 가장 짧은 길이. 여러 줄 값의 줄도 이보다 짧으면 혼자서는 찾지 않음
const MIN_BYTES: usize = 8;

/// 아는 비밀값과 모양 규칙으로 글을 가림. JSON 문자열은 푼 글에 씀.
/// 비밀값을 들고 있으므로 `Debug`를 구현하지 않음
pub struct Redactor {
    /// 값의 변형들. 한 값이 다른 값을 품을 수 있어 긴 것부터 둠
    forms: Vec<String>,
    /// 모르는 값을 모양으로도 찾는지
    shapes: bool,
}

impl Redactor {
    /// 8바이트보다 짧은 값은 넣지 않음
    pub fn new<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Redactor {
        let mut forms = BTreeSet::new();
        for value in values {
            let value = value.as_ref();
            if value.len() >= MIN_BYTES {
                add_forms(value, &mut forms);
            }
        }
        Redactor::with_forms(forms, true)
    }

    /// 원 저장소의 Go `Redact`와 글자까지 같게 가림. 모양 규칙이 없고 짧은 값도 넣음.
    /// 원 저장소의 시험 자료를 확인하는 데만 씀. 기록을 내보낼 때는 [`Redactor::new`]
    #[doc(hidden)]
    pub fn values_only<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Redactor {
        let forms = values.into_iter().flat_map(|v| go_forms(v.as_ref()));
        Redactor::with_forms(forms.collect(), false)
    }

    fn with_forms(mut forms: BTreeSet<String>, shapes: bool) -> Redactor {
        // 빈 글자를 바꾸면 모든 글자 사이에 ***가 들어감
        forms.remove("");
        let mut forms: Vec<String> = forms.into_iter().collect();
        forms.sort_by_key(|f| Reverse(f.len()));
        Redactor { forms, shapes }
    }

    /// 아는 값을 먼저 바꾸고 모양을 찾음. 모양을 먼저 바꾸면 값의 일부만 가려져 나머지를
    /// 찾지 못함
    pub fn text(&self, s: &str) -> String {
        self.masked(s).text
    }

    /// [`Redactor::text`]와 같되 줄 수를 지킴. 가린 자리에 든 줄바꿈은 그 표시 뒤에 남김.
    /// 줄바꿈을 빼면 `text`의 결과와 같음. 줄 번호로 글을 가리키는 쪽에서 씀
    pub fn text_keeping_lines(&self, s: &str) -> String {
        self.masked(s).with_lines()
    }

    fn masked(&self, s: &str) -> Masked {
        let mut out = Masked {
            text: s.to_string(),
            lost: Vec::new(),
        };
        for form in &self.forms {
            let found = out.text.match_indices(form.as_str());
            let edits: Vec<_> = found
                .map(|(at, found)| (at..at + found.len(), REDACTED.to_string()))
                .collect();
            out.apply(edits);
        }
        if !self.shapes {
            return out;
        }
        // 이미 가린 글을 다시 가려도 표시가 깨지지 않게 맞춤
        let text = &out.text;
        let mut spans = shapes::around_markers(text, shapes::find(text));
        // 셸의 줄 잇기(`\` 다음 줄바꿈)로 나뉜 값은 이은 글에서 찾음
        if let Some(joined) = Joined::new(text) {
            let known = self.forms.iter().flat_map(|form| {
                let found = joined.text.match_indices(form.as_str());
                found.map(|(at, form)| (at..at + form.len(), None))
            });
            let found = shapes::find(&joined.text).into_iter().chain(known);
            let found = found.map(|(range, kind)| (joined.original(range), kind));
            spans.extend(shapes::around_markers(text, found.collect()));
        }
        out.apply(shapes::edits(spans));
        // 가린 자리 바로 뒤는 새 토큰의 시작일 수 있음(`AKIA…sk-…`). 한 번만 더 찾음
        let text = &out.text;
        let spans = shapes::around_markers(text, shapes::find(text));
        out.apply(shapes::edits(spans));
        out
    }
}

/// 가린 글과, 가리면서 사라진 줄바꿈의 자리
struct Masked {
    text: String,
    /// (`text`의 자리, 그 앞에서 사라진 줄바꿈 수). 자리 순
    lost: Vec<(usize, usize)>,
}

impl Masked {
    /// `edits`는 겹치지 않고 앞에서부터인 (바꿀 자리, 넣을 글). 넣을 글에는 줄바꿈이 없음
    fn apply(&mut self, edits: Vec<(Range<usize>, String)>) {
        if edits.is_empty() {
            return;
        }
        let mut text = String::with_capacity(self.text.len());
        let mut lost = Vec::with_capacity(self.lost.len() + edits.len());
        let mut before = std::mem::take(&mut self.lost).into_iter().peekable();
        let mut at = 0;
        for (range, new) in edits {
            // 바꾸는 자리 앞의 것은 밀린 만큼만 옮김
            while let Some((p, n)) = before.next_if(|(p, _)| *p <= range.start) {
                lost.push((text.len() + (p - at), n));
            }
            text.push_str(&self.text[at..range.start]);
            text.push_str(&new);
            // 바꾸는 자리 안의 것은 넣은 글 뒤로 옮김
            let mut inside = self.text[range.clone()].matches('\n').count();
            while let Some((_, n)) = before.next_if(|(p, _)| *p < range.end) {
                inside += n;
            }
            if inside > 0 {
                lost.push((text.len(), inside));
            }
            at = range.end;
        }
        lost.extend(before.map(|(p, n)| (text.len() + (p - at), n)));
        text.push_str(&self.text[at..]);
        self.text = text;
        self.lost = lost;
    }

    fn with_lines(self) -> String {
        let mut out = String::with_capacity(self.text.len());
        let mut at = 0;
        for (p, n) in self.lost {
            out.push_str(&self.text[at..p]);
            out.extend(std::iter::repeat_n('\n', n));
            at = p;
        }
        out.push_str(&self.text[at..]);
        out
    }
}

/// 줄 잇기를 없앤 글과, 그 자리를 원래 글의 자리로 되돌리는 표
struct Joined {
    text: String,
    /// (이은 글의 자리, 원래 글의 자리). 조각이 시작하는 곳마다 하나
    pieces: Vec<(usize, usize)>,
}

impl Joined {
    fn new(s: &str) -> Option<Joined> {
        if !s.contains("\\\n") && !s.contains("\\\r\n") {
            return None;
        }
        let mut text = String::with_capacity(s.len());
        let mut pieces = Vec::new();
        let mut at = 0;
        for line in s.split_inclusive('\n') {
            let kept = line
                .strip_suffix("\\\n")
                .or_else(|| line.strip_suffix("\\\r\n"))
                .unwrap_or(line);
            pieces.push((text.len(), at));
            text.push_str(kept);
            at += line.len();
        }
        Some(Joined { text, pieces })
    }

    fn original(&self, range: Range<usize>) -> Range<usize> {
        let back = |at: usize| {
            // 빈 조각이 같은 자리에 있으면 뒤의 것
            let i = self.pieces.partition_point(|(joined, _)| *joined <= at);
            let (joined, original) = self.pieces[i - 1];
            original + (at - joined)
        };
        back(range.start)..back(range.end - 1) + 1
    }
}

/// 비밀값 하나가 글에 나타날 수 있는 꼴을 모두 더함
fn add_forms(value: &str, out: &mut BTreeSet<String>) {
    out.extend(go_forms(value));
    // 표 출력은 값을 한 줄로 줄임
    let one_line = value.split_whitespace().collect::<Vec<_>>().join(" ");
    out.insert(json_escape(&one_line));
    out.insert(one_line);
    let value = value.trim_end();
    // JSON 안에 다시 적은 JSON(도구 결과를 담은 기록)
    out.insert(json_escape(&json_escape(value)));
    // 셸: 따옴표 없이, 큰따옴표 안, 작은따옴표 안
    for form in [
        backslashed(value, " \t\"'\\$`!&;|()<>*?#~[]{}"),
        backslashed(value, "\"\\$`"),
        value.replace('\'', r"'\''"),
        percent_encoded(value),
    ] {
        out.insert(json_escape(&form));
        out.insert(form);
    }
}

fn backslashed(value: &str, special: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if special.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// 접속 주소에 적는 꼴
fn percent_encoded(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Go `secretForms`와 같은 꼴: 원래 값과 숨은 글을 지운 값, 그 둘의 줄바꿈을 LF나 CRLF로 통일한 값,
/// 앞의 모든 값에서 끝 공백을 뗀 값, 원래 값과 숨은 글을 지운 값의 줄 하나하나,
/// 앞의 모든 꼴을 JSON 문자열 안에 적은 것
fn go_forms(value: &str) -> Vec<String> {
    let mut forms = Vec::new();
    for v in [value.to_string(), hidden::strip_hidden(value)] {
        let lf = v.replace("\r\n", "\n").replace('\r', "\n");
        let crlf = lf.replace('\n', "\r\n");
        let lines = lf.split('\n').map(str::trim);
        let pieces = lines.filter(|l| l.len() >= MIN_BYTES && !is_pem_boundary(l));
        forms.extend(pieces.map(str::to_string));
        for form in [v, lf, crlf] {
            forms.push(form.trim_end().to_string());
            forms.push(form);
        }
    }
    let escaped: Vec<String> = forms.iter().map(|f| json_escape(f)).collect();
    forms.extend(escaped);
    forms
}

/// `-----BEGIN …-----`, `-----END …-----` 줄. 키마다 같은 글이라 비밀이 아님.
/// 이 줄만 가리면 글에 든 다른 개인 키의 머리도 사라져 모양 규칙이 그 키를 찾지 못함
fn is_pem_boundary(line: &str) -> bool {
    (line.starts_with("-----BEGIN ") || line.starts_with("-----END ")) && line.ends_with("-----")
}

/// JSON 문자열로 적은 꼴에서 바깥 따옴표를 뺀 것
fn json_escape(s: &str) -> String {
    let quoted = serde_json::Value::from(s).to_string();
    quoted[1..quoted.len() - 1].to_string()
}
