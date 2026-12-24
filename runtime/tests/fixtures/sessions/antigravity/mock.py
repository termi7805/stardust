# API de Gemini simulada: contesta con las palabras clave que aparecen en la conversación.
import http.server
import json
import time

WORDS = ("PRIMERO", "SEGUNDO", "TERCERO", "CUARTO")


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        asked = [c for c in body.get("contents", []) if c.get("role") != "model"]
        if "LENTO" in json.dumps(asked) and "TERCERO" not in json.dumps(asked):
            time.sleep(600)
        seen = "+".join(w for w in WORDS if w in json.dumps(asked))
        answer = {
            "candidates": [
                {
                    "content": {"role": "model", "parts": [{"text": seen}]},
                    "index": 0,
                    "finishReason": "STOP",
                }
            ],
            "usageMetadata": {
                "promptTokenCount": 10,
                "candidatesTokenCount": 5,
                "totalTokenCount": 15,
            },
        }
        data = f"data: {json.dumps(answer)}\r\n\r\n".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


http.server.ThreadingHTTPServer(("127.0.0.1", 8080), Handler).serve_forever()
