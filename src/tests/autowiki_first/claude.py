#!/usr/bin/env python3
"""A stand-in for Claude Code that knows one wiki. Its folder is its HOME:

answers/<ask>   the structured answer, as JSON. A reason check without one finds nothing to say.
hold/<ask>      it reads on until this is gone, Slice tells it to stop, or Slice is gone.
limit/<ask>     it is over its usage limit instead of answering.
calls           what each run was asked, given and able to read, one JSON object a line.

<ask> is "outline", "page <title>", "check <title>", or "again <title>" for a second reason check. For an update it is
"judge" or "edit <title>"; the judge's answer names pages by title, and those the prompt doesn't have are left out.
"""
import json
import os
import re
import select
import subprocess
import sys

HOME = os.environ["HOME"]


def at(*names):
    return os.path.join(HOME, *names)


def say(**event):
    print(json.dumps(event), flush=True)


def first_line():
    line = b""
    while not line.endswith(b"\n"):
        some = os.read(0, 65536)
        if not some:
            sys.exit(1)
        line += some
    return line


prompt = json.loads(first_line())["message"]["content"]


def named(mark):
    return next(l[len(mark):] for l in prompt.splitlines() if l.startswith(mark))


if prompt.startswith("# Plan a wiki"):
    ask = "outline"
elif prompt.startswith("# Write one wiki page"):
    ask = "page " + named("- Title: ")
elif prompt.startswith("# Decide which wiki pages"):
    ask = "judge"
elif prompt.startswith("# Update one wiki page"):
    ask = "edit " + named("- Page: ").rpartition(" (")[0]
else:
    ask = ("again " if "The page was checked once already" in prompt else "check ") + named("## The page: ")

files = {}
for folder, folders, names in os.walk("."):
    if ".git" in folders:
        folders.remove(".git")
    for name in names:
        path = os.path.join(folder, name)
        if name != ".git":
            files[path[2:]] = open(path).read()
head = subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
call = dict(ask=ask, pid=os.getpid(), argv=sys.argv[1:], cwd=os.getcwd(), env=dict(os.environ),
            prompt=prompt, files=files, head=head)
calls = os.open(at("calls"), os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
os.write(calls, (json.dumps(call) + "\n").encode())

say(type="system", subtype="init")
read = dict(type="tool_use", name="Read", input=dict(file_path=os.path.join(os.getcwd(), "README.md")))
say(type="assistant", message=dict(content=[read]))
while os.path.exists(at("hold", ask)):
    if select.select([0], [], [], 0.005)[0]:
        sys.exit()

if os.path.exists(at("limit", ask)):
    say(type="result", subtype="error_during_execution", is_error=True, api_error_status=429,
        result="You've hit your limit")
    sys.exit(1)
if ask.startswith("check ") and not os.path.exists(at("answers", ask)):
    answer = dict(checked=[])
else:
    answer = json.load(open(at("answers", ask)))
if ask == "judge":
    ids = {title: page for title, page in re.findall(r"^### (.+)\n\n- id: `(.+)`$", prompt, re.M)}
    ids |= {title: page for page, title in re.findall(r"^- `(.+?)` (.+?): ", prompt, re.M)}
    answer["pages"] = [entry | dict(page=ids[entry["page"]]) for entry in answer["pages"] if entry["page"] in ids]
usage = dict(input_tokens=100, cache_creation_input_tokens=20, cache_read_input_tokens=300, output_tokens=40)
say(type="result", subtype="success", is_error=False, result="", structured_output=answer, usage=usage)
# Like the real one, it stays for another prompt until its input closes.
os.read(0, 1)
