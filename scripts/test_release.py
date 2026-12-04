import base64
import hashlib
import json
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import release


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)

    def test_prepare_synchronizes_metadata_and_refuses_drift(self):
        for name in (
            "app/package.json", "app/package-lock.json", "app/src-tauri/tauri.conf.json",
            "app/src-tauri/Cargo.toml", "app/src-tauri/Cargo.lock",
        ):
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(release.ROOT / name, path)
        with patch.object(release, "ROOT", self.root):
            release.prepare("0.8.1-rc.10")
            self.assertEqual(release.version(), "0.8.1-rc.10")
            path = self.root / "app/package.json"
            path.write_text(path.read_text().replace("0.8.1-rc.10", "0.8.1"))
            with self.assertRaisesRegex(SystemExit, "versions differ"):
                release.version()
            release.prepare("0.8.1-rc.10")
            self.assertEqual(release.version(), "0.8.1-rc.10")
            with self.assertRaisesRegex(SystemExit, "Invalid release version"):
                release.prepare("0.8.1-rc.01")

    def test_stages_signed_updater_and_manual_installer_assets(self):
        tag = "v0.2.1"
        staged = self.root / "staged"
        for platform in ("windows-x86_64", "macos-aarch64", "macos-x86_64", "linux-x86_64"):
            source = self.root / platform
            for key, (bundle, extension) in release.FORMATS.items():
                if key == platform or key.startswith(f"{platform}-"):
                    (source / bundle).mkdir(parents=True)
                    (source / bundle / ("Pelita" + extension)).write_bytes(b"installer")
            _, bundle, extension = release.UPDATERS[platform.replace("macos-", "darwin-")]
            (source / bundle).mkdir(parents=True, exist_ok=True)
            (source / bundle / ("Pelita" + extension)).write_bytes(b"update")
            (source / bundle / ("Pelita" + extension + ".sig")).write_bytes(b"signature")
            release.stage(tag, platform, source, staged, signed=True)
        release.verify(tag, staged, signed=True)
        self.assertEqual(len(list(staged.iterdir())), 11)
        (staged / f"Pelita_{tag}-windows-x86_64.exe.sig").unlink()
        with self.assertRaisesRegex(SystemExit, "missing"):
            release.verify(tag, staged, signed=True)

    def test_manifest_binds_each_artifact_and_rejects_changed_uploads(self):
        tag = "v0.3.0-beta.2"
        signature = base64.b64encode(b"trusted comment: timestamp:1\tfile:bundle\tversion:0.3.0-beta.2\n")
        for name in release.expected_names(tag, signed=True):
            (self.root / name).write_bytes(signature if name.endswith(".sig") else b"artifact")

        with patch.object(release, "public_key", return_value="test public key"), patch.object(release.subprocess, "run") as run:
            run.return_value.returncode = 1
            with self.assertRaisesRegex(SystemExit, "Signature verification failed"):
                release.make_manifest(tag, self.root, "Release notes")
            run.reset_mock()
            run.return_value.returncode = 0
            release.make_manifest(tag, self.root, "Release notes")
            self.assertEqual(run.call_count, 4)

        manifest = json.loads((self.root / "latest.json").read_text())
        self.assertEqual(manifest["version"], tag[1:])
        self.assertEqual(manifest["notes"], "Release notes")
        self.assertEqual(set(manifest["platforms"]), {"windows-x86_64", "darwin-aarch64", "darwin-x86_64", "linux-x86_64"})
        uploads = []
        for path in self.root.iterdir():
            data = path.read_bytes()
            uploads.append({"name": path.name, "state": "uploaded", "size": len(data),
                            "digest": f"sha256:{hashlib.sha256(data).hexdigest()}"})
        release.verify_upload(tag, self.root, uploads)
        uploads[0]["digest"] = "sha256:wrong"
        with self.assertRaisesRegex(SystemExit, "upload verification failed"):
            release.verify_upload(tag, self.root, uploads)

        manifest["platforms"]["linux-x86_64"]["url"] = "https://unrelated.example/package"
        (self.root / "latest.json").write_text(json.dumps(manifest))
        with self.assertRaisesRegex(SystemExit, "mismatched platforms"):
            release.verify_upload(tag, self.root, uploads)

    def test_manifest_rejects_a_signature_for_another_version(self):
        tag = "v0.3.0"
        signature = base64.b64encode(b"trusted comment: timestamp:1\tversion:0.2.9\n")
        for name in release.expected_names(tag, signed=True):
            (self.root / name).write_bytes(signature if name.endswith(".sig") else b"artifact")
        with patch.object(release, "public_key", return_value="test public key"):
            with self.assertRaisesRegex(SystemExit, "Incorrect or missing signed version"):
                release.make_manifest(tag, self.root, "Release notes")


if __name__ == "__main__":
    unittest.main()
