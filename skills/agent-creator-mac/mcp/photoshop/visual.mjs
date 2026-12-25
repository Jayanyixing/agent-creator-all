// Keep the pinned server's startup, shutdown and document guards. Nothing is written to node_modules.
const dist = new URL('./node_modules/@alisaitteke/photoshop-mcp/dist/', import.meta.url)
const vendor = path => import(new URL(path, dist))

if (process.env.PSMCP_VISUAL !== '0') {
  try {
    const [{PhotoshopMCPServer}, {runSnippet}, {parseExtendScriptPayload}, {attach}] = await Promise.all([
      vendor('core/server.js'), vendor('tools/atomic-shared.js'),
      vendor('utils/extendscript-result.js'), import('./feedback.mjs')
    ])
    // The stock entry constructs its own server. Decorate that instance once, before stdio starts.
    const proto = PhotoshopMCPServer.prototype
    const start = proto.start
    if (typeof start !== 'function') throw new Error('Incompatible server lifecycle')
    proto.start = async function (...args) {
      proto.start = start
      const registry = this.toolRegistry
      if (registry?.get?.('photoshop_execute_script') && this.session?.getConnection &&
          !registry.has('photoshop_inspect_canvas')) {
        const connection = this.session.getConnection()
        const run = async jsx => parseExtendScriptPayload(await runSnippet(connection, jsx, 20000))
        const {hint} = attach(registry, run)
        if (typeof this.server?._instructions === 'string') {
          this.server._instructions += '\n\nCanvas feedback\n' + hint
        }
      } else {
        console.error('Unsupported Photoshop MCP version. Using stock tools.')
      }
      return start.apply(this, args)
    }
  } catch (e) {
    console.error('Visual extension unavailable. Loading stock MCP.', e.message)
  }
}
await vendor('index.js')
