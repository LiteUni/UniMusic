import { callPlugin, compilePlugin, setPluginVariables, unloadPlugin } from './runtime/compile.ts'
import './polyfills/install.ts'

globalThis.__unimusic_compile = compilePlugin
globalThis.__unimusic_call = callPlugin
globalThis.__unimusic_set_variables = setPluginVariables
globalThis.__unimusic_unload = unloadPlugin
