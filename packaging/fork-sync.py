"""The version and release notes of this fork's next release.

Used by .github/workflows/follow-the-original.yml after it merges the
original Spotifast into the fork:

    python packaging/fork-sync.py bump UPSTREAM_CARGO_TOML RELEASED
        sets the next version in Cargo.toml and Cargo.lock and prints it:
        one patch past the newer of the fork's and the original's version,
        so a release always counts as an update for both. RELEASED lists
        the fork's published releases, one tag a line: a version newer
        than the original's that a failed run left unpublished is used.

    python packaging/fork-sync.py notes VERSION CHANGES OUTPUT
        writes the release notes, listing CHANGES (one line a change, as
        `git log --format='- %s'` gives them).

Run its checks with `python -m doctest packaging/fork-sync.py`.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PACKAGE_VERSION = re.compile(r'^(\[package\][^\[]*?^version = ")([^"]+)(")', re.M | re.S)
LOCK_VERSION = re.compile(r'(name = "spotifast"\r?\nversion = ")([^"]+)(")')


def package_version(toml: str) -> str:
    """The `[package]` version in a Cargo.toml.

    >>> package_version('[package]\\nname = "x"\\nversion = "0.18.2"\\n[dependencies]\\ny = { version = "1" }\\n')
    '0.18.2'
    """
    found = PACKAGE_VERSION.search(toml)
    if not found:
        raise SystemExit("No [package] version in Cargo.toml")
    return found.group(2)


def numbers(version: str) -> tuple:
    """A version's three numbers, without any pre-release suffix.

    >>> numbers("0.19.0-rc.1")
    (0, 19, 0)
    """
    return tuple(int(part) for part in version.split("-")[0].split("."))


def next_version(ours: str, upstream: str, released: list) -> str:
    """One patch past the newer of the two versions, or the fork's own if it
    is newer and not published yet.

    >>> next_version("0.18.2", "0.18.0", ["v0.18.2"])
    '0.18.3'
    >>> next_version("0.18.2", "0.19.0", ["v0.18.2"])
    '0.19.1'
    >>> next_version("0.19.1", "0.19.1", ["v0.18.2"])
    '0.19.2'
    >>> next_version("0.19.1", "0.19.0", ["v0.18.2"])
    '0.19.1'
    """
    if numbers(ours) > numbers(upstream) and f"v{ours}" not in released:
        return ours
    major, minor, patch = max(numbers(ours), numbers(upstream))
    return f"{major}.{minor}.{patch + 1}"


def replace_once(pattern: re.Pattern, text: str, version: str, name: str) -> str:
    replaced, count = pattern.subn(lambda found: found.group(1) + version + found.group(3), text, count=1)
    if count != 1:
        raise SystemExit(f"No spotifast version in {name}")
    return replaced


def bump(upstream_toml: Path, released: Path) -> None:
    toml_path = ROOT / "Cargo.toml"
    lock_path = ROOT / "Cargo.lock"
    toml = toml_path.read_bytes().decode()
    version = next_version(
        package_version(toml),
        package_version(upstream_toml.read_bytes().decode()),
        released.read_text(encoding="utf-8").split(),
    )
    toml_path.write_bytes(replace_once(PACKAGE_VERSION, toml, version, "Cargo.toml").encode())
    lock = lock_path.read_bytes().decode()
    lock_path.write_bytes(replace_once(LOCK_VERSION, lock, version, "Cargo.lock").encode())
    print(version)


NOTES = """SpotiFast with karaoke lyrics, Canvas videos and more. A fork of [Spotifast](https://github.com/crmne/spotifast) by crmne.

The automation built this version: it takes in what changed in the original. Where the original changed the same lines as this fork, the fork's version stays, so karaoke, Canvas, producers, play counts and ratings keep working. It publishes only when every test passes.

### From the original

{changes}

### Installing (Windows)

If you have SpotiFast 0.18.2 or later, this version comes on its own: the app downloads it in the background and installs it the next time it starts.

For a new install:

1. Under **Assets** below, download `spotifast-v{version}-x86_64-pc-windows-msvc.zip`.
2. Unzip it (right-click, **Extract All**) and put the folder where SpotiFast should stay.
3. Start `spotifast.exe` in that folder. On the first start, Windows warns that the file isn't signed: click **More info**, then **Run anyway**.
4. To sign in, SpotiFast needs your own Client ID from Spotify; the sign-in screen explains how. Playing music needs Spotify Premium.
"""


def notes(version: str, changes: Path, output: Path) -> None:
    lines = [line for line in changes.read_text(encoding="utf-8").splitlines() if line.strip()]
    if not lines:
        listed = "- Nothing new: the last version, built again."
    elif len(lines) > 40:
        listed = "\n".join(lines[:40] + [f"- and {len(lines) - 40} more changes"])
    else:
        listed = "\n".join(lines)
    output.write_text(NOTES.format(version=version, changes=listed), encoding="utf-8")


def main() -> None:
    match sys.argv[1:]:
        case ["bump", upstream_toml, released]:
            bump(Path(upstream_toml), Path(released))
        case ["notes", version, changes, output]:
            notes(version, Path(changes), Path(output))
        case _:
            raise SystemExit(__doc__)


if __name__ == "__main__":
    main()
