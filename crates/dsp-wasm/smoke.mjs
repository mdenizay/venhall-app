// Wasm'ı içe aktarımsız yükler, işler ve hızını ölçer. Kullanım: node smoke.mjs <dosya.wasm>
import { readFileSync } from 'node:fs'

const module = new WebAssembly.Module(readFileSync(process.argv[2]))
const imports = WebAssembly.Module.imports(module)
console.log('imports:', imports.length)
console.log('exports:', WebAssembly.Module.exports(module).map((e) => e.name).join(' '))
const wasm = new WebAssembly.Instance(module, {}).exports

const state = wasm.venhall_dsp_create()
const size = wasm.venhall_dsp_frame_size()
for (const mode of [0, 1, 2]) {
  wasm.venhall_dsp_set_mode(state, mode)
  const ptr = wasm.venhall_dsp_frame(state)
  const frames = 3000
  let finite = true
  const start = performance.now()
  for (let n = 0; n < frames; n++) {
    const frame = new Float32Array(wasm.memory.buffer, ptr, size)
    for (let i = 0; i < size; i++) {
      const t = (n * size + i) / 48000
      frame[i] = 0.2 * Math.sin(2 * Math.PI * 180 * t) + 0.05 * (Math.random() - 0.5)
    }
    wasm.venhall_dsp_process(state)
    finite &&= frame.every(Number.isFinite)
  }
  const ms = (performance.now() - start) / frames
  console.log(`mode ${mode}: ${(ms * 1000).toFixed(0)} us/frame (${(10 / ms).toFixed(0)}x), finite=${finite}, latency=${wasm.venhall_dsp_latency_samples(state)}`)
}
console.log('memory:', wasm.memory.buffer.byteLength / 1024, 'KiB')
wasm.venhall_dsp_destroy(state)
