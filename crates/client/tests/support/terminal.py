"""`terminal.py <답> <프로그램> [인자…]`: 새 터미널에서 띄우고, `[y/N]`이 나올 때마다 답의 글자를 하나씩 침"""

import os
import pty
import signal
import sys

signal.alarm(60)
answers, program = sys.argv[1], sys.argv[2:]
pid, terminal = pty.fork()
if pid == 0:
    os.execv(program[0], program)
seen, used = b"", 0
while True:
    try:
        got = os.read(terminal, 4096)
    except OSError:
        break
    if not got:
        break
    seen += got
    os.write(1, got)
    while used < len(answers) and seen.count(b"[y/N]") > used:
        os.write(terminal, answers[used].encode() + b"\n")
        used += 1
sys.exit(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]))
