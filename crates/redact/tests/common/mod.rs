//! 시험들이 함께 쓰는 시간 재기

use std::time::{Duration, Instant};

use askt_redact::Redactor;

/// `part`를 되풀이한 글의 처리 시간이 길이에 비례하는지 봄. 선형이면 8배, 제곱이면 64배.
/// 바쁜 컴퓨터에서 한 번 늦은 것으로 실패하지 않게, 넘으면 더 재서 가장 짧은 값으로 판단함.
/// 작은 글은 여덟 번 이어 처리한 평균을 씀. 재는 시간의 길이가 큰 글과 같아야 부하가 양쪽에
/// 똑같이 걸림. 짧은 쪽만 운 좋게 빈틈에서 재면 배율이 부풂.
/// 정말 느린 규칙에서 끝없이 돌지 않게 세 번 잰 뒤 30초가 지났으면 그만 잼
pub fn assert_linear(r: &Redactor, part: &str) {
    let time = |bytes: usize, times: u32| -> Duration {
        let doc = part.repeat(bytes / part.len());
        let start = Instant::now();
        for _ in 0..times {
            std::hint::black_box(r.text(std::hint::black_box(&doc)));
        }
        start.elapsed() / times
    };
    let (mut small, mut large) = (Duration::MAX, Duration::MAX);
    let started = Instant::now();
    for round in 1..=10 {
        small = small.min(time(10_000, 8));
        large = large.min(time(80_000, 1));
        if round >= 3 && large < small * 24 + Duration::from_millis(50) {
            return;
        }
        if round >= 3 && started.elapsed() > Duration::from_secs(30) {
            break;
        }
    }
    panic!("{part:?}: {small:?}에서 {large:?}로 늘어남");
}
