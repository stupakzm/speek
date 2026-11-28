import unittest

from score import number_words, reference, wer, words


class Wer(unittest.TestCase):
    def test_identical(self):
        self.assertEqual(wer("a b c".split(), "a b c".split()), 0.0)

    def test_counts_substitution_deletion_insertion(self):
        ref = "the big bear ate".split()
        self.assertEqual(wer(ref, "the pig bear ate".split()), 0.25)
        self.assertEqual(wer(ref, "the bear ate".split()), 0.25)
        self.assertEqual(wer(ref, "the big big bear ate".split()), 0.25)

    def test_empty_hypothesis_is_all_deletions(self):
        self.assertEqual(wer("a b".split(), []), 1.0)


class Reference(unittest.TestCase):
    def test_numbers_prefix_each_sentence(self):
        ref = reference(1, 2, numbered=True)
        self.assertEqual(ref[:2], ["one", "we"])
        self.assertEqual(ref[ref.index("can") - 1], "two")
        self.assertNotIn("one", reference(1, 1, numbered=False))

    def test_number_words(self):
        self.assertEqual(number_words(7), "seven")
        self.assertEqual(number_words(30), "thirty")
        self.assertEqual(number_words(37), "thirty seven")

    def test_words_match_what_speek_types(self):
        self.assertEqual(words("I'm OK!"), ["i'm", "ok"])

    def test_digits_are_spelled_out(self):
        self.assertEqual(words("1. Call in 5 minutes"), ["one", "call", "in", "five", "minutes"])
        self.assertEqual(words("about 120 people"), ["about", "people"])

    def test_missing_lines_raise(self):
        with self.assertRaises(ValueError):
            reference(39, 45, numbered=False)


if __name__ == "__main__":
    unittest.main()
