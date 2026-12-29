#!/bin/sh
# Stands in for `gh` when the active account works but another saved account has expired:
# `gh auth status` fails, while API calls succeed.
case "$1" in
  api) echo '{"login":"example-user"}' ;;
  *) echo "X Failed to log in to github.com account old-user" >&2; exit 1 ;;
esac
