"""Package and sign a Windows release of this fork (jnhst43/spotifast).

The original's release workflow builds every platform and signs with its
publisher's key, which this fork doesn't have. This script does the
fork's part by hand, from a release build:

    py -3 packaging/fork-release.py 0.18.2 target/release/spotifast.exe \\
        %USERPROFILE%/.spotifast-release/update-signing-key.pem dist

It writes, in the output folder, what the app's updater reads
(src/updates.rs, fastframe-update):

- spotifast-vVERSION-x86_64-pc-windows-msvc.zip, the portable copy: a
  folder of that name with spotifast.exe, README.md, LICENSE and the
  spotifast-portable.txt marker. Started from there, the app updates
  itself.
- checksums.txt, the SHA-256 of the zip.
- checksums.txt.sig, the raw 64-byte Ed25519 signature of checksums.txt,
  made with OpenSSL from the private key, after checking that its public
  half is the one in assets/update-public-key.hex.

Publish them on a tag named vVERSION, marked latest, for example:

    gh release create vVERSION dist/* --title "SpotiFast Karaoke VERSION" \\
        --notes-file NOTES --latest

.github/workflows/follow-the-original.yml runs it every week, with the
key from the SPOTIFAST_FORK_SIGNING_KEY secret. The private key never goes
into the repository. Without it, no later
release can announce itself to copies already given out.
"""

import argparse
import hashlib
import os
import subprocess
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = "x86_64-pc-windows-msvc"
# OpenSSL 3 or later, which signs Ed25519 with -rawin: the one on PATH,
# or the one OPENSSL names.
OPENSSL = os.environ.get("OPENSSL", "openssl")


def public_key_hex(key: Path) -> str:
    """The Ed25519 public key of the private key at `key`, in hex."""
    der = subprocess.run(
        [OPENSSL, "pkey", "-in", str(key), "-pubout", "-outform", "DER"],
        check=True,
        capture_output=True,
    ).stdout
    return der[-32:].hex()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("version", help="the version, as in Cargo.toml")
    parser.add_argument("executable", type=Path, help="the release build's spotifast.exe")
    parser.add_argument("key", type=Path, help="the private signing key (PEM)")
    parser.add_argument("output", type=Path, help="the folder to write the release files to")
    args = parser.parse_args()

    embedded = (ROOT / "assets" / "update-public-key.hex").read_text().strip()
    if public_key_hex(args.key) != embedded:
        raise SystemExit("The key does not match assets/update-public-key.hex")

    args.output.mkdir(parents=True, exist_ok=True)
    stem = f"spotifast-v{args.version}-{TARGET}"
    archive = args.output / f"{stem}.zip"
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as zip:
        zip.write(args.executable, f"{stem}/spotifast.exe")
        zip.write(ROOT / "README.md", f"{stem}/README.md")
        zip.write(ROOT / "LICENSE", f"{stem}/LICENSE")
        zip.write(ROOT / "packaging" / "spotifast-portable.txt", f"{stem}/spotifast-portable.txt")

    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    checksums = args.output / "checksums.txt"
    checksums.write_bytes(f"{digest}  {archive.name}\n".encode())

    signature = args.output / "checksums.txt.sig"
    subprocess.run(
        [OPENSSL, "pkeyutl", "-sign", "-rawin", "-inkey", str(args.key),
         "-in", str(checksums), "-out", str(signature)],
        check=True,
    )
    if len(signature.read_bytes()) != 64:
        raise SystemExit("The signature is not 64 bytes")

    # Check it the way a copy of the app will, with the public half alone.
    with tempfile.TemporaryDirectory() as folder:
        public = Path(folder) / "public.pem"
        subprocess.run(
            [OPENSSL, "pkey", "-in", str(args.key), "-pubout", "-out", str(public)],
            check=True,
        )
        subprocess.run(
            [OPENSSL, "pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", str(public),
             "-in", str(checksums), "-sigfile", str(signature)],
            check=True,
            capture_output=True,
        )
    for path in (archive, checksums, signature):
        print(f"{path.stat().st_size:>10}  {path}")


if __name__ == "__main__":
    main()
