import gzip
import hashlib
from pathlib import Path
import subprocess
import tempfile
import unittest


PUBLISH_SCRIPT = Path(__file__).with_name("publishKingbaseArtifacts.sh").resolve()
REVISION = "a" * 40


class PublishKingbaseArtifactsTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="kes-mirror-test-")
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.remote = self.root / "remote.git"
        self.mirror = self.root / "mirror"
        self.artifacts = self.root / "artifacts"
        self.git("init", "--bare", "--initial-branch=main", str(self.remote))
        self.git("clone", str(self.remote), str(self.mirror))
        self.git("-C", str(self.mirror), "config", "user.name", "Test")
        self.git("-C", str(self.mirror), "config", "user.email", "test@example.invalid")
        (self.mirror / "README.md").write_text("Local test mirror\n")
        self.git("-C", str(self.mirror), "add", "README.md")
        self.git("-C", str(self.mirror), "commit", "-m", "Initialize mirror")
        self.git("-C", str(self.mirror), "push", "origin", "HEAD:main")
        self.write_artifacts()

    def git(self, *args):
        return subprocess.check_output(["git", *args], stderr=subprocess.STDOUT, text=True).strip()

    def write_artifacts(self, suffix=b""):
        for platform in ("debian-openssl-3.0.x", "windows"):
            binary = "schema-engine.exe" if platform == "windows" else "schema-engine"
            destination = self.artifacts / platform
            destination.mkdir(parents=True, exist_ok=True)
            raw = b"engine fixture " + platform.encode() + suffix
            archive = gzip.compress(raw, mtime=0)
            (destination / (binary + ".gz")).write_bytes(archive)
            newline = "\r\n" if platform == "windows" else "\n"
            for filename, data in ((binary, raw), (binary + ".gz", archive)):
                checksum = hashlib.sha256(data).hexdigest()
                (destination / (filename + ".sha256")).write_bytes(
                    (checksum + "  " + filename + newline).encode()
                )

    def publish(self, revision=REVISION, mirror=None):
        return subprocess.run(
            ["bash", str(PUBLISH_SCRIPT), str(self.artifacts), str(mirror or self.mirror), revision],
            capture_output=True,
            text=True,
        )

    def head(self):
        return self.git("-C", str(self.mirror), "rev-parse", "HEAD")

    def test_publishes_both_platforms_and_repeating_is_idempotent(self):
        before = self.head()
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        after = self.head()
        self.assertNotEqual(before, after)
        self.assertEqual(after, self.git("--git-dir", str(self.remote), "rev-parse", "refs/heads/main"))
        for platform in ("debian-openssl-3.0.x", "windows"):
            expected = self.artifacts / platform
            actual = self.mirror / "all_commits" / REVISION / platform
            self.assertEqual(sorted(p.name for p in actual.iterdir()), sorted(p.name for p in expected.iterdir()))
            for filename in expected.iterdir():
                self.assertEqual((actual / filename.name).read_bytes(), filename.read_bytes())
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.head(), after)

    def test_corrupt_second_platform_does_not_publish_either_platform(self):
        before = self.head()
        (self.artifacts / "windows" / "schema-engine.exe.gz").write_bytes(b"corrupt")
        result = self.publish()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.head(), before)
        self.assertFalse((self.mirror / "all_commits").exists())

    def test_valid_but_different_artifacts_cannot_replace_a_published_revision(self):
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        before = self.head()
        archive = self.mirror / "all_commits" / REVISION / "windows" / "schema-engine.exe.gz"
        previous_bytes = archive.read_bytes()
        self.write_artifacts(suffix=b"different build")
        result = self.publish()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Refusing to replace published artifact", result.stderr)
        self.assertEqual(self.head(), before)
        self.assertEqual(archive.read_bytes(), previous_bytes)

    def test_invalid_revision_and_nested_mirror_are_rejected(self):
        before = self.head()
        self.assertNotEqual(self.publish(revision="invalid").returncode, 0)
        nested = self.mirror / "nested"
        nested.mkdir()
        result = self.publish(mirror=nested)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("root of its own Git repository", result.stderr)
        self.assertEqual(self.head(), before)


if __name__ == "__main__":
    unittest.main()
