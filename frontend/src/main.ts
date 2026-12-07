import { mount } from 'svelte'
import './app.css'
import App from './Home.svelte'
import { applyTheme, storedTheme } from './lib/theme'

// Before the first paint, so the page never shows in another theme first.
applyTheme(storedTheme())

const app = mount(App, {
  target: document.getElementById('app')!,
})

export default app
