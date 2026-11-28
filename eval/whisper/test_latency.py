import unittest

from latency import lags


class Lags(unittest.TestCase):
    def test_lag_is_typed_minus_spoken_end_for_matching_words(self):
        said = [(1.0, "we"), (1.5, "should"), (2.0, "move")]
        got = [(2.0, "we"), (3.0, "should"), (3.5, "moon")]
        self.assertEqual(lags(said, got), [1.0, 1.5])

    def test_extra_typed_words_do_not_shift_the_alignment(self):
        said = [(1.0, "a"), (2.0, "b")]
        got = [(1.2, "x"), (1.5, "a"), (2.5, "b")]
        self.assertEqual(lags(said, got), [0.5, 0.5])


if __name__ == "__main__":
    unittest.main()
