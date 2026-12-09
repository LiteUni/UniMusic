import { callPlugin, compilePlugin } from './runtime/compile.ts'
import './polyfills/install.ts'

globalThis.__unimusic_compile = compilePlugin
globalThis.__unimusic_call = callPlugin
