"""Deadline-close ordering on the real socket; executed only on ci-runner."""

import socket
import threading
import time
import unittest

from display_control.socket_writes import WriteSocket


class WriteDeadlineCleanupTests(unittest.TestCase):
    def test_expired_send_closes_descriptor_before_return_even_if_timer_close_is_paused(self):
        sender, receiver = socket.socketpair()
        self.addCleanup(sender.close)
        self.addCleanup(receiver.close)
        sender.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 4096)
        caller = threading.current_thread()
        timer_at_close = threading.Event()
        release_timer = threading.Event()
        timer_threads = []

        class PausedTimerClose:
            def __getattr__(self, name):
                return getattr(sender, name)

            def close(self):
                if threading.current_thread() is not caller:
                    timer_threads.append(threading.current_thread())
                    timer_at_close.set()
                    # Shutdown already woke sendall. Hold only the timer's
                    # final close so the caller must own synchronous cleanup.
                    release_timer.wait(3)
                sender.close()

        bounded = WriteSocket(PausedTimerClose(), timeout=.05)
        try:
            started = time.monotonic()
            with self.assertRaises(OSError):
                bounded.send(b"x" * (4 * 1024 * 1024))
            self.assertLess(time.monotonic() - started, 1)
            self.assertTrue(timer_at_close.wait(1), "The actual timer did not reach close")
            self.assertEqual(sender.fileno(), -1,
                             "Expired send returned before its descriptor was closed")
            self.assertFalse(bounded._write_lock.locked())
        finally:
            release_timer.set()
            for timer in timer_threads:
                timer.join(2)
            sender.close()
        self.assertFalse(any(timer.is_alive() for timer in timer_threads))
