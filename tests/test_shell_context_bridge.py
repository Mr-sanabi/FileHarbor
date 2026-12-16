import unittest
from unittest.mock import Mock, patch

from fileharbor.ordinary_menu import ACCESS_DENIED, MISSING_ITEM, REFUSED_ELEVATION
from fileharbor.shell_menu_helper import handle_request, run_menu
from fileharbor.tree_web_api import TreeWebApi


class ShellContextBridgeTests(unittest.TestCase):
    def setUp(self):
        self.session = Mock()
        self.window = object()
        self.target = (r"D:\Scanned\file.txt", False)
        self.session.explorer_target.return_value = self.target

    def test_window_without_a_shell_route_can_still_reveal_a_file(self):
        bridge = TreeWebApi(self.session, self.window, None, native_context=False)
        self.assertFalse(bridge.tree_native_context_enabled())
        with patch("fileharbor.tree_web_api.show_context_menu") as native:
            with self.assertRaisesRegex(ValueError, "unavailable"):
                bridge.tree_context_menu(12, 3, 5, 6, False)
            native.assert_not_called()
        self.session.explorer_target.assert_not_called()

        with patch("fileharbor.tree_web_api.show_in_explorer") as explorer:
            bridge.tree_show_in_explorer(12, 3)
            explorer.assert_called_once_with(*self.target)

    def test_analysis_window_routes_menu_and_commands_to_the_ordinary_helper(self):
        bridge = TreeWebApi(self.session, self.window, None, ordinary_helper=True)
        self.assertTrue(bridge.tree_native_context_enabled())

        def finish(host, window, path, directory, x, y, extended, validate):
            self.assertIs(host, bridge._ordinary_helper)
            self.assertEqual((window, path, directory, x, y, extended),
                             (self.window, *self.target, 5, 6, True))
            validate()
            with self.assertRaisesRegex(ValueError, "Close the context menu"):
                bridge.tree_start(r"D:\Another folder")
            return "changed"

        with patch("fileharbor.tree_web_api.show_ordinary_context_menu", side_effect=finish), \
                patch("fileharbor.tree_web_api.show_context_menu") as in_process:
            self.assertEqual(bridge.tree_context_menu(12, 3, 5, 6, True), "changed")
            in_process.assert_not_called()
        self.session.start.assert_not_called()
        bridge.tree_start(r"D:\Another folder")
        self.session.start.assert_called_once_with(r"D:\Another folder")

    def test_commands_use_the_scanned_node_and_reject_a_stale_generation(self):
        bridge = TreeWebApi(self.session, self.window, None, native_context=True)

        def finish(window, path, directory, x, y, extended, validate):
            self.assertEqual((window, path, directory, x, y, extended),
                             (self.window, *self.target, 5, 6, False))
            validate()
            return "explorer"

        with patch("fileharbor.tree_web_api.show_context_menu", side_effect=finish), \
                patch("fileharbor.tree_web_api.show_in_explorer") as explorer:
            self.assertIsNone(bridge.tree_context_menu(12, 3, 5, 6, False))
            explorer.assert_called_once_with(*self.target)
            explorer.reset_mock()
            self.session.explorer_target.side_effect = [self.target, ValueError("Obsolete scan generation")]
            with self.assertRaisesRegex(ValueError, "Obsolete scan generation"):
                bridge.tree_context_menu(12, 3, 5, 6, False)
            explorer.assert_not_called()

    def test_helper_refuses_an_elevated_token_before_accessing_a_target(self):
        with patch("fileharbor.shell_menu_helper.native_context_available", return_value=False), \
                patch("fileharbor.shell_menu_helper._parse_item") as parse:
            self.assertEqual(run_menu([], Mock()), REFUSED_ELEVATION)
            parse.assert_not_called()

    def test_helper_reports_access_denied_and_missing_items_separately(self):
        with patch("fileharbor.shell_menu_helper.run_menu", side_effect=PermissionError):
            self.assertEqual(handle_request([], Mock()), {"result": ACCESS_DENIED})
        with patch("fileharbor.shell_menu_helper.run_menu", side_effect=FileNotFoundError):
            self.assertEqual(handle_request([], Mock()), {"result": MISSING_ITEM})
