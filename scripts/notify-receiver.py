import hashlib
import hmac
import http.server
import sys

port, body_out, verdict_out, secret = (
    int(sys.argv[1]),
    sys.argv[2],
    sys.argv[3],
    sys.argv[4],
)


class Receiver(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length)
        stamp = self.headers.get("X-Aerie-Timestamp", "")
        signature = self.headers.get("X-Aerie-Signature", "")
        expected = hmac.new(
            secret.encode(), f"{stamp}.{body.decode()}".encode(), hashlib.sha256
        ).hexdigest()
        with open(body_out, "wb") as handle:
            handle.write(body)
        with open(verdict_out, "w") as handle:
            handle.write("ok" if hmac.compare_digest(expected, signature) else "bad")
        self.send_response(200)
        self.end_headers()

    def log_message(self, *args):
        # The receiver writes its verdict to a file; the HTTP log would only add noise.
        pass


http.server.HTTPServer(("127.0.0.1", port), Receiver).handle_request()
