import sys
import tempfile
import unittest
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from digit_switch_config import load_switch_config, configured_occupancy
from tyd_digit_parser import DigitPoint


class SwitchConfigTests(unittest.TestCase):
    def test_explicit_aliases_and_exported_logic_bits(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'Digit.ini'
            (path.parent / 'CONDLL.ini').write_bytes((
                '[道岔]\n1=0,75,75<77>-L;0;0,75<77>-U;0;1,'
                '73<71>DG-QH;1;0,73<71>DG-QB;1;1\n'
                '[逻辑开关量]\n'
                '1=73<71>DG-QH,4,2,A;0;0;0,A;0;0;0,255\n'
                '2=73<71>DG-QB,4,2,A;0;0;1,A;0;0;1,255\n'
            ).encode('gbk'))
            points = [DigitPoint(1, '73<71>DG-QH', 0, 0, 1, 1000),
                      DigitPoint(2, '73<71>DG-QB', 1, 0, 1, 1000)]
            config = load_switch_config(path, points)
        for name in ('75', '77'):
            self.assertEqual(configured_occupancy(config, name, {0: 1, 1: 0}), 1)
            self.assertEqual(configured_occupancy(config, name, {0: 0, 1: 1}), 2)
            self.assertEqual(configured_occupancy(config, name, {0: 0}), -1)
        self.assertEqual(configured_occupancy(config, '7', {0: 1, 1: 0}), -1)

    def test_logic_and_inversion_without_exported_copy(self):
        switches = {'1': ('1-L', ['red', '1', '0'], ['white', '0', '2'])}
        logic = {0: (1, [['a', '1', '0', '0'], ['b', '0', '0', '1']])}
        config = switches, logic, {0: 0, 1: 1, 2: 2}, {}
        self.assertEqual(configured_occupancy(config, '1', {0: 0, 1: 1, 2: 0}), 1)
        self.assertEqual(configured_occupancy(config, '1', {0: 1, 1: 1, 2: 1}), 2)
        self.assertEqual(configured_occupancy(config, '1', {0: 0, 2: 0}), -1)
