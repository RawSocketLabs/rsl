"""The standards list and its fetcher: what a reader without access is told, and what is stored."""

import contextlib
import hashlib
import http.client
import io
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock
import urllib.error
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import standards  # noqa: E402

TEXT = b"the pinned document"
OPEN = {"id": "a", "file": "a@1.pdf", "access": "open", "url": "https://example.org/a.pdf",
        "sha256": hashlib.sha256(TEXT).hexdigest()}
PAID = {"id": "b", "file": "b@1.pdf", "access": "paid", "url": "https://example.org/b"}
MANUAL = {"id": "c", "file": "c@1.pdf", "access": "manual", "url": "https://example.org/c"}


class StandardsTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def refusal(self, document, reply):
        """The explanation given when `reply`, bytes or an error, is what the publisher sends."""
        get = mock.Mock(side_effect=[reply])
        with self.assertRaises(standards.Problem) as caught:
            standards.fetch(document, self.folder, get)
        self.assertEqual(list(self.folder.iterdir()), [], "nothing may be stored")
        return str(caught.exception)

    def run_main(self, *argv, reply=TEXT):
        """Exit code and output of the command with two documents and no network."""
        out = io.StringIO()
        with (mock.patch.dict(os.environ, {"RSL_STANDARDS_DIR": str(self.folder)}),
              mock.patch.object(standards, "load", lambda path: [
                  {"title": d["id"], **d} for d in (OPEN, PAID, MANUAL)]),
              mock.patch.object(standards, "download", side_effect=lambda url: reply),
              contextlib.redirect_stdout(out), contextlib.redirect_stderr(out)):
            return standards.main(argv), out.getvalue()

    def test_the_committed_list_is_well_formed(self):
        self.assertTrue(standards.load(standards.ROOT / "standards.toml"))

    def test_an_open_document_is_stored_only_with_the_pinned_bytes(self):
        self.assertIn("no longer serves", self.refusal(OPEN, b"a newer edition"))
        standards.fetch(OPEN, self.folder, lambda url: TEXT)
        self.assertEqual((self.folder / "a@1.pdf").read_bytes(), TEXT)
        self.assertEqual(standards.status(OPEN, self.folder), "here")

    def test_a_login_page_is_explained(self):
        page = b"\xef\xbb\xbf<!DOCTYPE html><title>Sign in</title>"
        self.assertIn("account", self.refusal(OPEN, page))
        forbidden = urllib.error.HTTPError(OPEN["url"], 403, "Forbidden", None, None)
        self.assertIn("account", self.refusal(OPEN, forbidden))

    def test_a_standard_that_is_a_web_page_is_not_taken_for_a_login_page(self):
        pinned = {d["id"]: d for d in standards.load(standards.ROOT / "standards.toml")}["w3c-png"]
        self.assertTrue(pinned["file"].endswith(".html"))
        self.assertIn("no longer serves", self.refusal(pinned, b"<!DOCTYPE html><title>New</title>"))

    def test_a_dropped_connection_is_explained(self):
        self.assertIn("could not download", self.refusal(OPEN, http.client.IncompleteRead(b"x")))
        reply = mock.Mock(headers={"Content-Length": "10"}, read=io.BytesIO(b"half").read)
        with self.assertRaisesRegex(standards.Problem, "cut short: 4 of 10"):
            standards.body(reply)

    def test_an_endless_reply_is_refused(self):
        reply = mock.Mock(headers={}, read=io.BytesIO(b"12345").read)
        with (mock.patch.object(standards, "MAX_BYTES", 4),
              self.assertRaisesRegex(standards.Problem, "larger than 4")):
            standards.body(reply)

    def test_a_redirect_away_from_https_is_refused(self):
        request = urllib.request.Request(OPEN["url"])
        with self.assertRaisesRegex(standards.Problem, "not https"):
            standards.HttpsOnly().redirect_request(request, None, 302, "", {}, "http://example.org")

    def test_a_folder_that_cannot_be_written_is_explained(self):
        (self.folder / "file").write_bytes(b"")
        with self.assertRaisesRegex(standards.Problem, "could not save"):
            standards.fetch(OPEN, self.folder / "file", lambda url: TEXT)

    def test_a_stale_file_is_reported_and_replaced(self):
        (self.folder / "a@1.pdf").write_bytes(b"an older edition")
        self.assertIn("not the pinned bytes", standards.status(OPEN, self.folder))
        self.assertEqual(self.run_main("fetch")[0], 0)
        self.assertEqual((self.folder / "a@1.pdf").read_bytes(), TEXT)

    def test_a_paid_document_fails_a_fetch_only_when_named(self):
        self.assertEqual(self.run_main("fetch")[0], 0)
        self.assertEqual(self.run_main("fetch", "b")[0], 1)

    def test_a_manual_copy_needs_no_purchase_claim_or_automatic_download(self):
        with mock.patch.object(standards, "download") as download:
            with self.assertRaises(standards.Problem):
                standards.fetch(MANUAL, self.folder)
            download.assert_not_called()
        instruction = f"obtain a copy from {MANUAL['url']}"
        self.assertIn(instruction, standards.status(MANUAL, self.folder))
        self.assertEqual(self.run_main("fetch")[0], 0)
        code, output = self.run_main("fetch", "c")
        self.assertEqual(code, 1)
        self.assertIn(instruction, output)
        copy = self.folder / MANUAL["file"]
        self.assertIn(str(copy), output)
        self.assertFalse(copy.exists())
        copy.write_bytes(TEXT)
        self.assertEqual(self.run_main("fetch", "c")[0], 0)
        self.assertIn("edition not checked", standards.status(MANUAL, self.folder))

    def test_a_failed_fetch_is_not_also_listed_as_free_to_fetch(self):
        code, output = self.run_main("fetch", reply=b"a newer edition")
        self.assertEqual(code, 1)
        self.assertIn("no longer serves", output)
        self.assertNotIn("free: run", output)

    def test_a_paid_document_says_where_to_buy_it_and_where_to_put_it(self):
        message = self.refusal(PAID, TEXT)
        self.assertIn(PAID["url"], message)
        self.assertIn(str(self.folder / "b@1.pdf"), message)
        self.assertIn("must be bought", standards.status(PAID, self.folder))

    def test_downloads_never_land_in_the_repository(self):
        worktree, clone = self.folder / "worktree", self.folder / "clone"
        worktree.mkdir()
        (worktree / ".git").write_text("gitdir: elsewhere")
        (clone / ".git").mkdir(parents=True)
        (clone / ".git" / "HEAD").write_text("ref: refs/heads/main")
        for inside in (standards.ROOT / "docs", worktree / "docs", clone / "docs"):
            with (mock.patch.dict(os.environ, {"RSL_STANDARDS_DIR": str(inside)}),
                  self.assertRaisesRegex(standards.Problem, "RSL_STANDARDS_DIR")):
                standards.store()


if __name__ == "__main__":
    unittest.main()
