#!/bin/sh
# Installs dbdoc for the current user (no root needed) and puts `dbdoc` on PATH.
#
#   sh install.sh              install or reinstall (run it from an unpacked release or a checkout)
#   sh install.sh --uninstall  remove it again
#
# Layout (default ${XDG_DATA_HOME:-~/.local/share}/dbdoc, change with DBDOC_INSTALL=/path):
#   versions/<version>/   the dbdoc files (and the killer runtime) of one version
#   current               the active version (`dbdoc update` switches it, with a backup in `previous`)
#   bin/dbdoc             the shim; ~/.local/bin/dbdoc (or $DBDOC_BIN/dbdoc) points at it
# Running it again is safe. ~/.dbdoc (config, logs, snapshots) is never touched.
set -eu

SRC="$(cd "$(dirname "$0")" && pwd)"
DIR="${DBDOC_INSTALL:-${XDG_DATA_HOME:-$HOME/.local/share}/dbdoc}"
BIN="${DBDOC_BIN:-$HOME/.local/bin}"
MARK="# added by dbdoc install.sh"
NO_PATH=0
UNINSTALL=0
for a in "$@"; do
  case "$a" in
    --uninstall) UNINSTALL=1 ;;
    --no-path) NO_PATH=1 ;;
    -h|--help) sed -n '2,11p' "$0"; exit 0 ;;
    *) echo "install.sh: unknown option $a" >&2; exit 2 ;;
  esac
done

profiles() {
  for f in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.zshrc"; do
    [ -f "$f" ] && echo "$f"
  done
  return 0
}

if [ "$UNINSTALL" = 1 ]; then
  if [ -d "$DIR/versions" ] && [ -f "$DIR/current" ]; then
    rm -rf "$DIR"
    echo "removed $DIR"
  else
    echo "dbdoc is not installed in $DIR (nothing to do)"
  fi
  if [ -f "$BIN/dbdoc" ] && grep -q "dbdoc shim" "$BIN/dbdoc" 2>/dev/null; then
    rm -f "$BIN/dbdoc"
    echo "removed $BIN/dbdoc"
  fi
  for f in $(profiles); do
    if grep -q "$MARK" "$f"; then
      grep -v "$MARK" "$f" > "$f.dbdoc-tmp" && mv "$f.dbdoc-tmp" "$f"
      echo "removed the PATH line from $f"
    fi
  done
  echo "your config and logs in $HOME/.dbdoc were left alone"
  exit 0
fi

[ -f "$SRC/dbdoc.killer" ] || { echo "install.sh: no dbdoc.killer in $SRC; run it from the dbdoc folder" >&2; exit 2; }
VERSION="$(sed -n 's/^DBDOC_VERSION *= *"\([^"]*\)".*/\1/p' "$SRC/lib/util.killer" | head -n 1)"
[ -n "$VERSION" ] || { echo "install.sh: cannot read DBDOC_VERSION from lib/util.killer" >&2; exit 2; }

TARGET="$DIR/versions/$VERSION"
STAGE="$TARGET.installing"
mkdir -p "$DIR/versions" "$DIR/bin" "$BIN"
rm -rf "$STAGE"
mkdir -p "$STAGE"
for f in dbdoc.killer dbdoc README.md LICENSE killer KILLER-RUNTIME.txt; do
  [ -f "$SRC/$f" ] && cp "$SRC/$f" "$STAGE/"
done
for d in lib ui_app examples; do
  [ -d "$SRC/$d" ] && cp -R "$SRC/$d" "$STAGE/$d"
done
chmod +x "$STAGE/dbdoc"
[ -f "$STAGE/killer" ] && chmod +x "$STAGE/killer"
if [ ! -f "$STAGE/killer" ]; then
  if [ -n "${KILLER:-}" ] && [ -f "$KILLER" ]; then
    cp "$KILLER" "$STAGE/killer" && chmod +x "$STAGE/killer" && rm -f "$STAGE/KILLER-RUNTIME.txt"
    echo "bundled the Killer runtime from \$KILLER ($KILLER)"
  elif ! command -v killer >/dev/null 2>&1; then
    echo "warning: no killer runtime found: put it in $TARGET/killer, on PATH, or set KILLER" >&2
  fi
fi
rm -rf "$TARGET"
mv "$STAGE" "$TARGET"

OLD=""
[ -f "$DIR/current" ] && OLD="$(head -n 1 "$DIR/current" | tr -d '[:space:]')"
if [ -n "$OLD" ] && [ "$OLD" != "$VERSION" ] && [ -d "$DIR/versions/$OLD" ]; then
  printf '%s\n' "$OLD" > "$DIR/previous"
fi
printf '%s\n' "$VERSION" > "$DIR/current.tmp"
mv -f "$DIR/current.tmp" "$DIR/current"

cat > "$DIR/bin/dbdoc" <<EOF
#!/bin/sh
# dbdoc shim (written by install.sh): runs the version named in $DIR/current.
DBDOC_INSTALL="$DIR"
export DBDOC_INSTALL
exec "$DIR/versions/\$(head -n 1 "$DIR/current" | tr -d '[:space:]')/dbdoc" "\$@"
EOF
chmod +x "$DIR/bin/dbdoc"
if [ "$BIN" != "$DIR/bin" ]; then
  cp "$DIR/bin/dbdoc" "$BIN/dbdoc"
  chmod +x "$BIN/dbdoc"
fi

if [ "$NO_PATH" = 0 ]; then
  case ":$PATH:" in
    *":$BIN:"*) ;;
    *)
      files="$(profiles)"
      [ -n "$files" ] || { touch "$HOME/.profile"; files="$HOME/.profile"; }
      added=""
      for f in $files; do
        if ! grep -q "$MARK" "$f"; then
          printf '\nexport PATH="%s:$PATH" %s\n' "$BIN" "$MARK" >> "$f"
          added="$added $f"
        fi
      done
      [ -z "$added" ] || echo "added $BIN to PATH in:$added (open a new shell to use it)"
      ;;
  esac
fi
echo "dbdoc $VERSION installed in $TARGET"
[ -n "$OLD" ] && [ "$OLD" != "$VERSION" ] && echo "  (was $OLD; it stays in versions/ as the backup)"
echo "  run: dbdoc version    uninstall: sh install.sh --uninstall"
