// JavaScriptCore worker, with no DOM, page scripts, host callbacks or network.
var console = {log(){}, warn(){}, error(){}};
var performance = {now: () => Date.now()};
var Module = {
  INITIAL_MEMORY: 896 * 1024 * 1024,
  instantiateWasm(imports, ready) {
    const binary = new WebAssembly.Module(globalThis.binary);
    const gemm = {};
    for (const {module, name} of WebAssembly.Module.imports(binary)) {
      if (module !== 'wasm_gemm') continue;
      const fallback = name.replace(/_([a-z])/g, (_, c) => c.toUpperCase()) + 'Fallback';
      gemm[name] = (...args) => Module.asm[fallback](...args);
    }
    const instance = new WebAssembly.Instance(binary, {...imports, wasm_gemm:gemm});
    ready(instance);
    globalThis.binary = null;
    return instance.exports;
  }
};
