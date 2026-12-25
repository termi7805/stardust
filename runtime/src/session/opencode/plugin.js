import { writeSync } from "node:fs"

const tell = (told) => {
  try {
    writeSync(2, `${JSON.stringify({ stardust: told })}\n`)
  } catch {}
}

const watch = async (updates) => {
  for await (const { data } of updates) {
    const { kind, status, childSessionID: child, time } = data.info
    if (kind === "subagent" && status !== "running") tell({ child, status, at: time.completed })
  }
}

export default {
  id: "stardust",
  setup(context) {
    watch(context.event.subscribe({ types: ["experimental.job.updated"] })).catch(() => {})
    tell("watching")
  },
}
