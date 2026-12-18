"""The version and release notes of this fork's next release.

Used by .github/workflows/follow-the-original.yml after it merges the
original Spotifast into the fork:

    python packaging/fork-sync.py bump UPSTREAM_CARGO_TOML
        sets the next version in Cargo.toml and Cargo.lock and prints it:
        one patch past the newer of the fork's and the original's version,
        so a release always counts as an update for both.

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


def next_version(ours: str, upstream: str) -> str:
    """One patch past the newer of the two versions.

    >>> next_version("0.18.2", "0.18.0")
    '0.18.3'
    >>> next_version("0.18.2", "0.19.0")
    '0.19.1'
    >>> next_version("0.19.1", "0.19.1")
    '0.19.2'
    """
    major, minor, patch = max(numbers(ours), numbers(upstream))
    return f"{major}.{minor}.{patch + 1}"


def replace_once(pattern: re.Pattern, text: str, version: str, name: str) -> str:
    replaced, count = pattern.subn(lambda found: found.group(1) + version + found.group(3), text, count=1)
    if count != 1:
        raise SystemExit(f"No spotifast version in {name}")
    return replaced


def bump(upstream_toml: Path) -> None:
    toml_path = ROOT / "Cargo.toml"
    lock_path = ROOT / "Cargo.lock"
    toml = toml_path.read_bytes().decode()
    version = next_version(package_version(toml), package_version(upstream_toml.read_bytes().decode()))
    toml_path.write_bytes(replace_once(PACKAGE_VERSION, toml, version, "Cargo.toml").encode())
    lock = lock_path.read_bytes().decode()
    lock_path.write_bytes(replace_once(LOCK_VERSION, lock, version, "Cargo.lock").encode())
    print(version)


NOTES = """SpotiFast mit Karaoke-Lyrics, Canvas-Videos und mehr. Ein Fork von [Spotifast](https://github.com/crmne/spotifast) von crmne.

Diese Version hat die Automatik gebaut: Sie übernimmt die Änderungen des Originals. Wo das Original dieselben Stellen geändert hat wie dieser Fork, bleibt die Fassung des Forks, damit Karaoke, Canvas, Produzenten, Abspielzahlen und Ratings erhalten bleiben. Veröffentlicht wird nur, wenn alle Tests bestehen.

### Vom Original übernommen

{changes}

### Installation (Windows)

Wer SpotiFast ab Version 0.18.2 hat, bekommt diese Version von selbst: Die App lädt sie im Hintergrund und installiert sie beim nächsten Start.

Neu installieren:

1. Unten unter **Assets** die Datei `spotifast-v{version}-x86_64-pc-windows-msvc.zip` herunterladen.
2. Die ZIP-Datei entpacken (Rechtsklick, **Alle extrahieren**) und den Ordner dorthin legen, wo SpotiFast bleiben soll.
3. Im Ordner `spotifast.exe` starten. Beim ersten Start warnt Windows, weil die Datei nicht signiert ist: **Weitere Informationen**, dann **Trotzdem ausführen**.
4. Zum Anmelden braucht SpotiFast eine eigene Client-ID von Spotify, die Anmeldung erklärt es. Zum Abspielen braucht es Spotify Premium.
"""


def notes(version: str, changes: Path, output: Path) -> None:
    lines = [line for line in changes.read_text(encoding="utf-8").splitlines() if line.strip()]
    if not lines:
        listed = "- Nichts Neues: eine Neuauflage der letzten Version."
    elif len(lines) > 40:
        listed = "\n".join(lines[:40] + [f"- und {len(lines) - 40} weitere Änderungen"])
    else:
        listed = "\n".join(lines)
    output.write_text(NOTES.format(version=version, changes=listed), encoding="utf-8")


def main() -> None:
    match sys.argv[1:]:
        case ["bump", upstream_toml]:
            bump(Path(upstream_toml))
        case ["notes", version, changes, output]:
            notes(version, Path(changes), Path(output))
        case _:
            raise SystemExit(__doc__)


if __name__ == "__main__":
    main()
