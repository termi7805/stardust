# API de Gemini simulada: contesta con las palabras clave y los archivos que aparecen en la
# conversación. Con LEE pide leer el archivo cuya ruta acompaña al mensaje y contesta lo leído; con
# CIEGO rechaza las imágenes, como un modelo que no las admite.
import base64
import hashlib
import http.server
import json
import re
import time

WORDS = ("PRIMERO", "SEGUNDO", "TERCERO", "CUARTO")


def digest(data):
    return hashlib.sha256(base64.b64decode(data)).hexdigest()[:8]


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        asked = [c for c in body.get("contents", []) if c.get("role") != "model"]
        if "LENTO" in json.dumps(asked) and "TERCERO" not in json.dumps(asked):
            time.sleep(600)
        if "CIEGO" in json.dumps(asked):
            message = "image input is not supported by this model"
            error = {"code": 400, "message": message, "status": "INVALID_ARGUMENT"}
            return self.answer(400, "application/json", json.dumps({"error": error}))
        parts = [part for content in asked for part in content["parts"]]
        media = [part["inlineData"] for part in parts if "inlineData" in part]
        media = [f"{m['mimeType']}:{digest(m['data'])}" for m in media]
        seen = "+".join([w for w in WORDS if w in json.dumps(asked)] + media)
        reply = {"text": seen}
        last = body["contents"][-1]["parts"]
        read = [part["functionResponse"] for part in last if "functionResponse" in part]
        path = re.search(r"LEE\n\n.*\n- (.+)", "".join(part.get("text", "") for part in last))
        if read:
            reply = {"text": json.dumps(read, ensure_ascii=False)}
        elif path:
            reply = {"functionCall": {"name": "read_file", "args": {"Path": path[1]}}}
        answer = {
            "candidates": [
                {
                    "content": {"role": "model", "parts": [reply]},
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
        self.answer(200, "text/event-stream", f"data: {json.dumps(answer)}\r\n\r\n")

    def answer(self, status, kind, data):
        data = data.encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


http.server.ThreadingHTTPServer(("127.0.0.1", 8080), Handler).serve_forever()
