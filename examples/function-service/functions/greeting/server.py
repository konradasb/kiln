"""A function that greets, and counts the requests of its instance."""

import json
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

# This stands for the import of large libraries. It happens only during the deployment.
time.sleep(3)
requests = 0


class Handler(BaseHTTPRequestHandler):
    """Answers each request with a JSON document."""

    def do_GET(self) -> None:
        """Greets the name in the path."""
        global requests
        requests += 1
        greeting = {"message": f"hello {self.path[1:] or 'world'}", "requests": requests}
        content = json.dumps(greeting).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)


HTTPServer(("127.0.0.1", 8080), Handler).serve_forever()
