# API de OpenAI simulada: apunta en «pedidos» lo último que ha dicho la persona y contesta con su
# primera línea. Unas palabras clave piden una herramienta, un subagente, una espera o un error.
# «SUBAGENTE ROTO» falla al empezar y «SUBAGENTE LARGO» no acaba nunca.
# «LEE» pide leer el último adjunto, y lo leído queda en «leidos».
import http.server
import json
import re
import time


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.send_error(404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        said = [(n, i) for n, i in enumerate(body["input"]) if i.get("role") == "user"]
        text = "".join(map(self.shown, said[-1][1]["content"]))
        if "Reply with only the title" in text:
            return self.send_error(500)
        with open("pedidos", "a") as log:
            log.write(json.dumps([body["model"], len(said), text], ensure_ascii=False) + "\n")
        if "CUOTA" in text or "TAREA-ROTA" in text and "background-result" not in text:
            return self.fail(429, "You exceeded your current quota", "insufficient_quota")
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.send("response.created", response={"id": "r", "created_at": 1, "model": body["model"]})
        after = json.dumps(body["input"][said[-1][0] :])
        done = "function_call_output" in after
        if "structured summary" in text:
            heads = dict.fromkeys(re.findall(r"^#+ .+$", text, re.M))
            self.say("\n\n".join(f"{head}\n- RESUMEN" for head in heads))
        elif "TAREA-LARGA" in text and not done:
            self.call("shell", {"command": "sleep MARCA"})
        elif "TAREA-MEDIA" in text:
            steps = after.count('"function_call_output"')
            asked = {"agent": "general", "description": "nieta", "prompt": "TAREA-HIJA"}
            if steps == 0:
                self.say("Miro la carpeta.")
                self.call("shell", {"command": "echo hola; exit 3"})
            elif steps == 1:
                self.call("subagent", asked)
            else:
                self.say("media hecha")
        elif "TAREA-HIJA" in text and "background-result" not in text:
            time.sleep(2)
            self.say("hija hecha")
        elif "SUBAGENTE" in text and not done:
            tasks = {"ROTO": "TAREA-ROTA", "LARGO": "TAREA-LARGA", "ANIDADO": "TAREA-MEDIA"}
            task = next((task for word, task in tasks.items() if word in text), "TAREA-HIJA")
            asked = {"agent": "general", "description": "hija", "prompt": task}
            self.call("subagent", asked)
        elif "LEE" in text and not done:
            self.call("read", {"path": re.findall(r"^- (.+)$", text, re.M)[-1]})
        elif "LENTO" in text and not done:
            self.call("shell", {"command": "sleep MARCA"})
        else:
            if done:
                with open("leidos", "a") as log:
                    log.write(after + "\n")
            self.say("OK " + text.strip().splitlines()[-1])
        usage = {"input_tokens": 1000, "output_tokens": 100}
        self.send("response.completed", response={"id": "r", "usage": usage})

    def shown(self, part):
        kind = re.match(r"data:([^;]+)", part.get("image_url") or part.get("file_data") or "")
        return f"[{part['type']} {kind[1]}]" if kind else part["text"]

    def fail(self, status, message, code):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        error = {"error": {"message": message, "type": code, "code": code}}
        self.wfile.write(json.dumps(error).encode())

    def send(self, kind, **event):
        self.wfile.write(f"event: {kind}\ndata: {json.dumps({'type': kind, **event})}\n\n".encode())
        self.wfile.flush()

    def say(self, text):
        item = {"type": "message", "id": "m", "role": "assistant", "content": []}
        self.send("response.output_item.added", output_index=0, item=item)
        where = {"item_id": "m", "output_index": 0, "content_index": 0}
        self.send("response.output_text.delta", **where, delta=text)
        self.send("response.output_item.done", output_index=0, item=item)

    def call(self, name, asked):
        call = f"c{time.time_ns()}"
        item = {"type": "function_call", "id": f"f{call}", "call_id": call, "name": name}
        item |= {"arguments": json.dumps(asked), "status": "completed"}
        self.send("response.output_item.added", output_index=0, item=item | {"arguments": ""})
        self.send("response.output_item.done", output_index=0, item=item)


http.server.ThreadingHTTPServer(("127.0.0.1", 8080), Handler).serve_forever()
