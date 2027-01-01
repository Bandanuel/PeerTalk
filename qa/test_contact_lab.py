"""Run with python -m unittest discover -s qa -p test_contact_lab.py."""
import collections
import queue
import unittest
from contact_lab import Worker, _EOF
from contact_summary import summarize


class ContactLabTests(unittest.TestCase):
    def test_empty_ticket_is_not_eof(self):
        worker = Worker.__new__(Worker)
        worker.out = queue.Queue()
        for value in (None, {"ticket": "ready"}, _EOF):
            worker.out.put(value)
        self.assertIsNone(worker.response())
        self.assertEqual(worker.response()["ticket"], "ready")
        with self.assertRaises(RuntimeError):
            worker.response()

    def test_initial_delivery_does_not_imply_recovery(self):
        empty = {"sessions": [], "events": [], "samples": []}
        row = dict(origin="W", W=empty, L=empty, utc="", scenario="restart",
                   index=1, scope="local", version="test", mode="auto",
                   budget_s=5, warm_s=0, success=True, phase="recovery", recovery=False)
        result = summarize(row, collections.Counter())
        self.assertTrue(result["first_contact"])
        self.assertFalse(result["success"])
