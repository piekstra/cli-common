"""Print every binary name the Cargo manifests on stdin declare.

Input: manifests separated by lines of exactly "\x1e". Each manifest's
package name (when it has no [[bin]] with autobins off) and every [[bin]]
name are printed, one per line. Used by sign-checks.sh to bind a binary
name to the repository whose tag is being signed.
"""

import sys
import tomllib


def main() -> None:
    names = set()
    for text in sys.stdin.read().split("\n\x1e\n"):
        if not text.strip():
            continue
        doc = tomllib.loads(text)
        package = doc.get("package", {})
        bins = doc.get("bin", [])
        for b in bins:
            if isinstance(b, dict) and isinstance(b.get("name"), str):
                names.add(b["name"])
        if isinstance(package.get("name"), str) and package.get("autobins", True):
            names.add(package["name"])
    for name in sorted(names):
        print(name)


main()
