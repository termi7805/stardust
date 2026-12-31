import { spawn } from "node:child_process"

const program = PROGRAM
const names = {
  "session.execution.started": "started",
  "session.step.started": "step",
  "session.tool.input.started": "tool",
  "permission.asked": "asks",
  "form.created": "asks",
  "permission.replied": "answered",
  "form.replied": "answered",
  "form.cancelled": "answered",
  "session.execution.succeeded": "succeeded",
  "session.execution.failed": "failed",
  "session.execution.interrupted": "interrupted",
}
const types = ["session.created", "session.inbox.enqueued", "session.text.ended", ...Object.keys(names)]

const send = (said) =>
  new Promise((done) => {
    const child = spawn(program, ["hook", "opencode"], {
      stdio: ["pipe", "ignore", "ignore"],
      detached: process.platform !== "win32",
      windowsHide: true,
      timeout: 1000,
      killSignal: "SIGKILL",
    })
    child.on("error", done)
    child.on("exit", done)
    child.stdin.on("error", () => {})
    child.stdin.end(JSON.stringify(said))
    child.unref()
  }).catch(() => {})

export default {
  id: "stardust",
  setup(ctx) {
    const here = ctx.location.directory
    const shared = !process.argv.includes("--stdio")
    const stop = new AbortController()
    const sessions = new Map()
    const queues = new Map()
    let pending = 0

    const tell = (said) => {
      if (pending > 200 && said.event === "tool") return
      pending++
      const queue = (queues.get(said.session) ?? Promise.resolve()).then(async () => {
        await send(said)
        pending--
        if (queues.get(said.session) === queue) queues.delete(said.session)
      })
      queues.set(said.session, queue)
    }
    const session = async (id) => {
      if (!sessions.has(id)) {
        const info = await ctx.session.get({ sessionID: id })
        sessions.set(id, { ...info, id, open: new Set() })
      }
      return sessions.get(id)
    }
    const above = async (one) => (one.parentID ? above(await session(one.parentID)) : one)

    const hear = async ({ type, created, data }) => {
      const id = data.sessionID ?? data.form.sessionID
      if (type === "session.created") sessions.set(id, { ...data, id, open: new Set() })
      const own = await session(id)
      const event = names[type]
      const over = ["succeeded", "failed", "interrupted"].includes(event)
      if (over && !own.open.size) sessions.delete(id)
      if (own.location.directory !== here) return
      const top = await above(own)
      const inside = own !== top
      if (type === "session.created" && inside) top.open.add(id)
      if (type === "session.text.ended") own.answer = data.text
      if (type === "session.inbox.enqueued" && data.item.type === "user") {
        own.asked = true
        own.prompt = data.item.payload.text
        own.typed = "agents" in data.item.payload
      }
      if (!event || (event === "step" && inside)) return
      if (over && inside) top.open.delete(id)
      const starts = event === "started" || event === "step"
      tell({
        event,
        at: created,
        session: top.id,
        folder: top.location.directory,
        server: process.pid,
        shared,
        child: inside ? id : undefined,
        agent: own.agent,
        asked: top.asked === true,
        typed: top.typed,
        prompt: starts && !inside ? own.prompt : undefined,
        name: event === "step" ? data.model?.id : data.name,
        answer: event === "succeeded" ? own.answer : undefined,
        error: data.error?.type,
        busy: top.open.size > 0,
      })
    }

    void (async () => {
      try {
        for await (const event of ctx.event.subscribe({ types, signal: stop.signal })) {
          await hear(event).catch(() => {})
        }
      } catch {}
    })()
    return async () => {
      stop.abort()
      await Promise.race([Promise.all(queues.values()), new Promise((done) => setTimeout(done, 300))])
    }
  },
}
