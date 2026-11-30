#!/usr/bin/env bash
# From the project root: hooks/post-edit.sh FILE...
set -u
files=()
for path in "$@"; do
    case "$path" in
        *.rs)
            [[ "$path" == /* ]] || path="./$path"
            files+=("$path")
            ;;
    esac
done
(( ${#files[@]} )) || exit 0
fplint --no-clippy "${files[@]}" && exit 0
status=$?
case "$status" in
    1) echo "fplint found a blocking issue in the edit." >&2 ;;
    2) echo "fplint could not complete the fast check." >&2 ;;
    *) echo "fplint invocation failed (exit $status)." >&2 ;;
esac
exit "$status"
