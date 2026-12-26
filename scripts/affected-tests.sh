#!/usr/bin/env bash
# Reads changed paths on stdin and prints the packages whose tests they can affect.
# A path no line below names runs every package, so a new folder is tested until it is added here.
set -euo pipefail

core='' app_kit='' api='' merge='' app='' server='' slice=''
while IFS= read -r path; do
  case "$path" in
    # The design doc tests in slice-core read these two.
    docs/AUTO_MERGE.md | docs/AUTO_WIKI.md) core=1 ;;
    src/* | assets/*) slice=1 ;;
    # Slice's remote tests build and run the server binaries.
    crates/slice-app-kit/*) app_kit=1 api=1 merge=1 app=1 slice=1 ;;
    crates/slice-api/*) api=1 app=1 slice=1 ;;
    crates/slice-merge/*) merge=1 app=1 slice=1 ;;
    crates/slice-app/*) app=1 slice=1 ;;
    crates/slice-server/*) server=1 slice=1 ;;
    scripts/affected-tests.sh) core=1 app_kit=1 api=1 merge=1 app=1 server=1 slice=1 ;;
    # No test in the workspace reads these.
    docs/* | scripts/* | tests/tear-remote/* | tests/tear-api-bot/* | tests/tear-server-apps/* | AGENTS.md | GLOSSARY.md | .gitignore | .github/workflows/macos.yml) ;;
    *) core=1 app_kit=1 api=1 merge=1 app=1 server=1 slice=1 ;;
  esac
done
echo ${core:+-p slice-core} ${app_kit:+-p slice-app-kit} ${api:+-p slice-api} ${merge:+-p slice-merge} ${app:+-p slice-app} ${server:+-p slice-server} ${slice:+-p slice}
