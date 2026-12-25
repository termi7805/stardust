import { writeSync } from "node:fs"

const MAX_TEXT = 60_000
const MAX_DETAIL = 400
const PREFIX = "You are a subagent spawned by another session."

const pause = new Int32Array(new SharedArrayBuffer(4))

const tell = (told) => {
  let left = Buffer.from(`${JSON.stringify({ stardust: told })}\n`)
  for (let waits = 0; left.length > 0 && waits < 500; ) {
    try {
      left = left.subarray(writeSync(2, left))
    } catch (error) {
      if (error.code !== "EAGAIN") return
      Atomics.wait(pause, 0, 0, 2)
      waits += 1
    }
  }
}

const short = (input) => {
  const texts = Object.entries(input ?? {}).filter(([, value]) => typeof value === "string")
  return Object.fromEntries(texts.map(([name, value]) => [name, value.slice(0, MAX_DETAIL)]))
}

const children = new Set()
const tools = new Map()
const nested = new Set()

const heard = {
  "experimental.job.updated": ({ info }) => {
    const { kind, status, childSessionID: child, time } = info
    if (kind === "subagent" && status !== "running") tell({ child, status, at: time.completed })
  },
  "session.created": ({ sessionID, parentID }) => {
    if (parentID) children.add(sessionID)
  },
  "session.inbox.enqueued": ({ sessionID: inside, item }) => {
    const { text } = item.payload
    if (item.type !== "user" || !text?.startsWith(PREFIX)) return
    children.add(inside)
    tell({ inside, asked: text.slice(PREFIX.length, MAX_TEXT) })
  },
  "session.text.ended": ({ sessionID: inside, text }) => {
    tell({ inside, text: text.slice(0, MAX_TEXT) })
  },
  "session.tool.input.started": ({ id, name }) => {
    tools.set(id, name)
  },
  "session.tool.called": ({ sessionID: inside, id, input }) => {
    tell({ inside, step: id, tool: tools.get(id) ?? "?", input: short(input) })
    tools.delete(id)
  },
  "session.tool.progress": ({ sessionID: inside, id, metadata }, at) => {
    if (!metadata?.sessionID || nested.has(id)) return
    nested.add(id)
    tell({ inside, opens: id, child: metadata.sessionID, at })
  },
  "session.tool.success": ({ sessionID: inside, id }) => {
    if (!nested.has(id)) tell({ inside, ended: id, failed: false })
  },
  "session.tool.failed": ({ sessionID: inside, id }) => {
    tell({ inside, ended: id, failed: true })
  },
}

const ALWAYS = ["experimental.job.updated", "session.created", "session.inbox.enqueued"]

const watch = async (updates) => {
  for await (const { type, data, created } of updates) {
    try {
      if (ALWAYS.includes(type) || children.has(data.sessionID)) heard[type]?.(data, created)
    } catch {}
  }
}

export default {
  id: "stardust",
  setup(context) {
    watch(context.event.subscribe({ types: Object.keys(heard) })).catch(() => {})
    tell("watching")
  },
}
