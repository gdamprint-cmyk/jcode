"""Local-only operator audit regressions. Requires Playwright + Chromium."""
import json
from pathlib import Path
import unittest

from playwright.sync_api import sync_playwright


SCRIPT = (Path(__file__).resolve().parents[1] / "crates/jcode-app-core/src/tool/browser_audit.js").read_text("utf8")


class Audit(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pw = sync_playwright().start()
        cls.browser = cls.pw.chromium.launch()

    @classmethod
    def tearDownClass(cls):
        cls.browser.close()
        cls.pw.stop()

    def setUp(self):
        self.page = self.browser.new_page(viewport={"width": 800, "height": 500})
        self.page.route("**/*", lambda route: route.abort())
        self.page.set_default_timeout(2500)

    def tearDown(self):
        self.page.context.close()

    def sample(self, content=None):
        p = self.page
        if content is not None:
            p.set_content('<!doctype html><style>body{margin:0}button,textarea{width:128px;height:40px}</style>' + content)
        state = "()=>[scrollX,scrollY,document.activeElement?.outerHTML,...Array.from(document.querySelectorAll('*'),e=>[e.scrollLeft,e.scrollTop])]"
        initial = p.evaluate(state)
        result = p.evaluate(SCRIPT)
        self.assertEqual(p.evaluate(state), initial)
        self.assertEqual(result["checked"], result["hit"] + result["blocked"] + result["deferred"])
        return result

    def test_modal_backdrops_do_not_block_the_background(self):
        self.sample('<button>Back</button><dialog><button>Close</button></dialog>')
        self.page.evaluate("document.querySelector('dialog').showModal()")
        r = self.sample()
        self.assertEqual((r["checked"], r["hit"], r["blocked"]), (1, 1, 0))
        self.page.evaluate("document.querySelector('dialog').close()")
        self.page.wait_for_function("() => !document.activeElement?.closest('dialog')")
        self.assertEqual(self.sample()["hit"], 1)
        r = self.sample('<button>Back</button><div style="position:fixed;inset:0"><div role="dialog" aria-modal="true"><button>Close</button></div></div>')
        self.assertEqual((r["checked"], r["hit"], r["blocked"]), (1, 1, 0))
        self.assertTrue(r["partial"])
        r = self.sample('<button>Back</button><div hidden role="dialog" aria-modal="true"><button>Close</button></div>')
        self.assertEqual(r["hit"], 1)
        self.assertFalse(r["partial"])

    def test_wrong_recipient_is_reported_without_page_strings(self):
        result = self.sample("""
            <article style="width:60px"><button data-secret="SECRET">SECRET</button></article>
            <article><textarea style="position:absolute;left:55px;top:0">SECRET</textarea></article>
        """)
        self.assertEqual((result["hit"], result["blocked"]), (1, 1))
        issue = result["issues"][0]
        self.assertEqual((issue["reason"], issue["target"], issue["by"]), ("wrong-control", "button", "textarea"))
        self.assertIn("outside-group", [i["reason"] for i in result["issues"]])
        self.assertNotIn("SECRET", json.dumps(result))

    def test_hidden_scroll_cannot_be_proved_by_automation(self):
        result = self.sample('<div id="pane" style="overflow:hidden;height:90px"><div style="height:600px"></div><button>A</button></div>')
        self.assertEqual(result["blocked"], 1)
        self.page.mouse.move(10, 50)
        self.page.mouse.wheel(0, 800)
        self.page.evaluate("new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(true))))")
        self.assertEqual(self.page.locator("#pane").evaluate("e=>e.scrollTop"), 0)
        self.page.locator("button").scroll_into_view_if_needed()
        self.assertGreater(self.page.locator("#pane").evaluate("e=>e.scrollTop"), 0)
        self.assertTrue(self.page.locator("button").is_visible())
        self.assertEqual(self.sample()["issues"][0]["reason"], "clipped")

    def test_wheel_can_reveal_the_bottom_of_a_partly_visible_button(self):
        r = self.sample('<div style="height:100px;overflow:hidden"><div style="height:100px;overflow:auto"><div style="height:75px"></div><button>A</button></div></div>')
        self.assertEqual((r["hit"], r["warnings"], r["blocked"]), (1, 0, 0))
        r = self.sample('<div style="height:100px;overflow:hidden"><div style="height:75px"></div><button>A</button></div>')
        self.assertEqual((r["hit"], r["warnings"], r["blocked"]), (1, 1, 0))
        self.assertEqual(r["issues"][0]["reason"], "cropped")

    def test_real_wheel_scroll_changes_coverage(self):
        result = self.sample('<div style="overflow:hidden;height:160px"><div id="pane" style="height:100px;overflow:auto"><div style="height:520px"></div><button>OK</button></div></div>')
        self.assertEqual((result["deferred"], result["blocked"]), (1, 0))
        self.page.mouse.move(30, 40)
        self.page.mouse.wheel(0, 900)
        self.page.wait_for_function('document.querySelector("#pane").scrollTop>0')
        self.assertEqual(self.sample()["hit"], 1)

    def test_document_overflow_and_fixed_footer(self):
        result = self.sample('<div style="height:900px"></div><button>Next</button><button style="position:fixed;left:5px;bottom:10px">Now</button>')
        self.assertEqual((result["deferred"], result["hit"], result["blocked"]), (1, 1, 0))
        self.page.add_style_tag(content="body{overflow:hidden}")
        self.assertEqual(self.sample()["blocked"], 1)

    def test_disabled_nested_and_intentionally_hidden(self):
        result = self.sample("""
           <button><span><b>Nested</b></span></button><button disabled>A</button>
           <input type=hidden><section inert><button>B</button></section>
           <section aria-hidden="true"><button>C</button></section>
           <div style="opacity:0"><button>D</button></div>
           <button style="display:none">E</button><details><summary>More</summary><button>F</button></details>
           <input type="file" style="position:absolute;width:1px;height:1px">
        """)
        self.assertEqual((result["checked"], result["hit"], result["blocked"]), (2, 2, 0))
        self.assertFalse(result["partial"])

    def test_overlay_and_intentional_cropping(self):
        result = self.sample('<button>Save</button><div style="position:absolute;top:0;left:0;width:150px;height:60px"></div>')
        self.assertEqual(result["issues"][0]["reason"], "covered")
        result = self.sample('<div style="width:96px;overflow:clip"><button>Save</button></div>')
        self.assertEqual((result["hit"], result["blocked"], result["warnings"]), (1, 0, 1))
        self.assertEqual(result["issues"][0]["reason"], "cropped")
        self.assertEqual(self.sample('<div style="width:52px;overflow:clip"><button>Save</button></div>')["blocked"], 1)

    def test_fixed_scroller_and_fixed_offscreen_control(self):
        r = self.sample('<aside style="position:fixed;inset:0 auto auto 0;height:150px;overflow:auto"><div style="height:760px"></div><button>A</button></aside>')
        self.assertEqual((r["deferred"], r["blocked"]), (1, 0))
        r = self.sample('<button style="position:fixed;top:800px">A</button>')
        self.assertEqual(r["blocked"], 1)

    def test_interactive_child_is_a_different_recipient(self):
        r = self.sample('<div role="button" style="width:128px;height:40px"><button>B</button></div>')
        self.assertEqual((r["hit"], r["blocked"]), (1, 1))
        self.assertEqual(r["issues"][0]["reason"], "wrong-control")

    def test_function_body_used_by_bridge_matches_playwright(self):
        expected = self.sample('<button>Sample</button>')
        self.assertEqual(self.page.evaluate("() => {return " + SCRIPT + "}"), expected)

    def test_empty_embedded_and_bounded(self):
        for html in ["", "<button>A</button><iframe></iframe>", "<canvas></canvas><button>A</button>"]:
            self.assertTrue(self.sample(html)["partial"])
        result = self.sample('<button>One</button>' * 600)
        self.assertTrue(result["partial"])
        self.assertLessEqual(result["checked"], 256)
        self.assertLessEqual(len(result["issues"]), 8)

    def test_large_early_group_does_not_hide_collisions(self):
        result = self.sample('<div style="width:1px;overflow:hidden">' + '<button style="display:block">a</button>' * 8 +
                             '</div><button style="position:fixed;top:0;left:160px">B</button>' +
                             '<input style="position:fixed;top:5px;left:165px;height:22px">')
        self.assertGreaterEqual(result["blocked"], 9)
        self.assertEqual(result["issues"][0]["reason"], "wrong-control")


if __name__ == "__main__":
    unittest.main()
