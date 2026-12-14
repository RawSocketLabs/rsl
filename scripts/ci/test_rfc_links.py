"""RFC link tests: link text must name the RFC and section its rfc-editor.org URL points at."""

import unittest

import rfc_links

BASE = "https://www.rfc-editor.org/rfc/"


class CheckLinkTests(unittest.TestCase):
    def test_matching_links_pass(self):
        for text, url in [("RFC 1035 §4.2.2", "rfc1035.html#section-4.2.2"),
                          ("RFC 1035 § 4.2", "rfc1035.html#section-4.2"),
                          ("RFC 1928 §§3–6", "rfc1928.html#section-3"),
                          ("RFC 1928 §§4 and 6", "rfc1928.html#section-4"),
                          ("RFC 8446 Appendix B.4", "rfc8446.html#appendix-B.4"),
                          ("RFC 1035", "rfc1035.html")]:
            self.assertIsNone(rfc_links.check_link(text, BASE + url), text)

    def test_mismatches_fail(self):
        for text, url in [("RFC 1034 §4.2", BASE + "rfc1035.html#section-4.2"),
                          ("RFC 1035 §4.2", BASE + "rfc1035.html#section-4.2.2"),
                          ("RFC 1035 § 4.2", BASE + "rfc1035.html"),
                          ("RFC 1035 §4.2", BASE + "rfc1035.html"),
                          ("RFC 1035", BASE + "rfc1035.html#section-4"),
                          ("RFC 8446 Appendix B", BASE + "rfc8446.html#section-B"),
                          ("RFC 1035", "https://rfc-editor.org/rfc/rfc1035.txt")]:
            self.assertIsNotNone(rfc_links.check_link(text, url), text)

    def test_only_citations_are_scanned(self):
        line = ("[RFC Editor HTML](https://www.rfc-editor.org/rfc/rfc4231.html) "
                "[RFC 5869 record](https://www.rfc-editor.org/info/rfc5869/) "
                "[RFC 1035 §4](https://www.rfc-editor.org/rfc/rfc1035.html#section-4)")
        self.assertEqual([m[1] for m in rfc_links.LINK.finditer(line)], ["RFC 1035 §4"])

    def test_tracked_files_have_no_mismatched_links(self):
        self.assertEqual(rfc_links.main([]), 0)


if __name__ == "__main__":
    unittest.main()
