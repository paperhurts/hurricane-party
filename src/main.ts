import { mount } from 'svelte'
import './app.css'
import App from './App.svelte'
import { refuseDrops } from './lib/drops'

refuseDrops()

const app = mount(App, {
  target: document.getElementById('app')!,
})

export default app
