#!/usr/bin/env python3
"""`askt ask --local`의 `--guides`나 `--records`를 끄고 켠 결과를 견줌. 진짜 모델을 부르며 돈이 듦.

질문 파일은 한 줄에 질문 하나. 질문마다 끔과 켬을 번갈아 `--repeat`번 묻고 표를 표준 출력에 냄.
질문의 글, 답의 글, 저장소의 위치는 표에 적지 않음. 근거가 된 파일의 경로는 적음.
맞았는지는 사람이 채점함. `--answers`를 주면 askt의 화면을 새 폴더에 그대로 남김.

부르기 전에 상한을 셈: 질문 수 x 반복 x 2 x `--max-cost`가 `--budget`을 넘으면 하나도 부르지 않음.

종료 코드: 0 다 잼, 1 재다가 멈춤(잰 것까지 표를 냄), 2 인자가 잘못됨
"""

import argparse
import re
import subprocess
import sys
from collections import Counter
from decimal import Decimal, InvalidOperation
from pathlib import Path

MODES = ("끔", "켬")
COMPARED = {"guides": "안내 문서", "records": "내 기록"}


def parse(out):
    """askt의 화면에서 수를 뽑음. 비용 줄이 없으면 askt의 화면이 아니므로 `None`"""
    lines = out.splitlines()
    # AI의 문장은 도구의 줄 바로 위에만 있음. 문장이 다른 줄을 흉내 내도 세지 않게 뺌
    marks = [i for i, line in enumerate(lines) if re.match(r"    ◆ \[\d+\]", line)]
    sentences = {i - 1 for i in marks}
    own = [line for i, line in enumerate(lines) if i not in sentences]
    found = {"claims": len(marks), "dropped": Counter(), "why": None, "files": set()}
    cost = None
    for line in own:
        if m := re.fullmatch(r"  근거 확인에 걸려 뺀 문장 \d+개\((.*)\)", line):
            for part in m[1].split(", "):
                why, count = part.rsplit(" ", 1)
                found["dropped"][why] += int(count)
        elif m := re.fullmatch(r"  모름: (.*)", line):
            found["why"] = m[1]
        elif m := re.match(r" \[\d+\] (?:커밋 (\w+) |(.*):\d+-\d+$)", line):
            found["files"].add(f"커밋 {m[1]}" if m[1] else m[2])
        elif re.match(r" \[\d+\] 기록 ", line):
            found["files"].add("기록")
        elif m := re.fullmatch(r"비용 (.*) \(상한 \$[\d.]+\), ([\d.]+)초", line):
            cost, found["seconds"] = m[1], float(m[2])
    if cost is None:
        return None
    exact = re.fullmatch(r"\$([\d.]+)", cost)
    # 「모름」이나 「이상」이면 얼마인지 알 수 없음
    found["cost"] = Decimal(exact[1]) if exact else None
    return found


def money(text):
    try:
        value = Decimal(text)
    except InvalidOperation:
        raise argparse.ArgumentTypeError("달러가 아님") from None
    if not value.is_finite() or value <= 0:
        raise argparse.ArgumentTypeError("0보다 커야 함")
    return value


def count(text):
    if not text.isascii() or not text.isdigit() or int(text) < 1:
        raise argparse.ArgumentTypeError("1 이상의 정수여야 함")
    return int(text)


def cell(text):
    return text.replace("|", "\\|")


def row(name, mode, runs):
    dropped = sum((r["dropped"] for r in runs), Counter())
    whys = Counter(r["why"] for r in runs if r["why"])
    known = [r["cost"] for r in runs if r["cost"] is not None]
    cost = f"${sum(known, Decimal(0)):.4f}"
    if len(known) < len(runs):
        cost += f" 이상({len(runs) - len(known)}번은 모름)"
    kinds = ", ".join(f"{why} {n}" for why, n in sorted(dropped.items()))
    cells = [
        name,
        mode,
        f"{sum(r['claims'] > 0 for r in runs)}/{len(runs)}",
        str(sum(r["claims"] for r in runs)),
        str(dropped.total()) + (f" ({kinds})" if kinds else ""),
        cost,
        f"{sum(r['seconds'] for r in runs) / len(runs):.1f}",
        ", ".join(f"{why} {n}" for why, n in sorted(whys.items())) or "-",
    ]
    return "| " + " | ".join(map(cell, cells)) + " |"


def report(questions, results, compared):
    out = [
        f"| 질문 | {compared} | 답이 나옴 | 문장 | 뺀 문장 | 비용 | 평균 초 | 모름의 까닭 |",
        "|---|---|---|---|---|---|---|---|",
    ]
    for q in range(len(questions)):
        for mode in MODES:
            if runs := results[q, mode]:
                out.append(row(f"Q{q + 1}", mode, runs))
    for mode in MODES:
        if runs := [r for q in range(len(questions)) for r in results[q, mode]]:
            out.append(row("모두", mode, runs))
    out += ["", f"| 질문 | {compared} | 번 | 근거 |", "|---|---|---|---|"]
    for q in range(len(questions)):
        for mode in MODES:
            for n, r in enumerate(results[q, mode], 1):
                files = ", ".join(sorted(r["files"])) or "-"
                out.append(f"| Q{q + 1} | {mode} | {n} | {cell(files)} |")
    return "\n".join(out)


def main():
    p = argparse.ArgumentParser(
        description="askt ask의 --guides나 --records를 끄고 켠 결과를 견줌. 진짜 모델을 불러 돈이 듦"
    )
    p.add_argument("--askt", required=True, help="askt 실행 파일")
    p.add_argument("--repo", required=True, help="물어볼 저장소의 맨 위 폴더")
    p.add_argument("--questions", required=True, type=Path, help="한 줄에 질문 하나")
    p.add_argument("--budget", required=True, type=money, help="모두 합친 달러의 상한")
    p.add_argument("--compare", choices=COMPARED, default="guides", help="끄고 켤 옵션")
    p.add_argument(
        "--answers",
        type=Path,
        help="askt의 화면을 남길 새 폴더. 답과 내 대화가 들 수 있어 저장소에 올리지 않음",
    )
    p.add_argument("--repeat", type=count, default=3)
    p.add_argument("--max-cost", type=money, default=Decimal("0.20"), help="질문 하나의 상한")
    p.add_argument("--claude", help="Claude Code 실행 파일. 기본은 PATH의 claude")
    p.add_argument("--model", help="기본은 askt의 기본값")
    a = p.parse_args()
    try:
        text = a.questions.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as e:
        p.error(f"질문 파일을 읽지 못함: {type(e).__name__}")
    questions = [line.strip() for line in text.splitlines() if line.strip()]
    if not questions:
        p.error("질문이 없음")
    if any(q.startswith("-") for q in questions):
        p.error("질문이 -로 시작함")
    most = len(questions) * a.repeat * len(MODES) * a.max_cost
    if most > a.budget:
        p.error(f"상한을 다 쓰면 ${most}로 --budget ${a.budget}을 넘음. 부르지 않음")

    command = [a.askt, "ask", "--local", "--repo", a.repo, "--max-cost", str(a.max_cost)]
    for name, value in (("--claude", a.claude), ("--model", a.model)):
        if value:
            command += [name, value]
    if a.answers:
        try:
            a.answers.mkdir(mode=0o700)
        except OSError as e:
            p.error(f"--answers 폴더를 새로 만들지 못함: {type(e).__name__}")
    results = {(q, mode): [] for q in range(len(questions)) for mode in MODES}
    stopped = None
    for n in range(a.repeat):
        for q, question in enumerate(questions):
            # 늘 같은 쪽이 먼저면 캐시와 시간대의 차이가 한쪽에 몰림
            for mode in MODES if (n + q) % 2 == 0 else MODES[::-1]:
                options = [f"--{a.compare}"] if mode == "켬" else []
                try:
                    done = subprocess.run(
                        [*command, *options, question],
                        stdin=subprocess.DEVNULL,
                        capture_output=True,
                        encoding="utf-8",
                        errors="replace",
                    )
                except OSError as e:
                    p.error(f"askt를 띄우지 못함: {type(e).__name__}")
                found = parse(done.stdout) if done.returncode in (0, 2) else None
                if found is None:
                    stopped = f"Q{q + 1} {mode} {n + 1}번째에서 askt가 {done.returncode}로 끝남"
                    print(done.stderr, end="", file=sys.stderr)
                    break
                results[q, mode].append(found)
                if a.answers:
                    name = f"Q{q + 1}-{mode}-{n + 1}.txt"
                    (a.answers / name).write_text(done.stdout, encoding="utf-8")
            if stopped:
                break
        if stopped:
            break
    print(report(questions, results, COMPARED[a.compare]))
    if stopped:
        print(f"\n다 재지 못함: {stopped}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
