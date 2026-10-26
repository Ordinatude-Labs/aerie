import { describe, expect, it } from 'vitest'
import { mount } from '@vue/test-utils'
import App from '../App.vue'
import { vuetify } from '../plugins/vuetify'
import { phaseStatus } from '../status'
import { router } from '../router'

async function mountApp(): Promise<ReturnType<typeof mount>> {
  await router.push('/')
  await router.isReady()
  return mount(App, { global: { plugins: [vuetify, router] } })
}

describe('App', () => {
  it('names the product', async () => {
    const wrapper = await mountApp()
    expect(wrapper.text()).toContain('Aerie')
  })

  it('shows every status line', async () => {
    const wrapper = await mountApp()
    for (const line of phaseStatus) {
      expect(wrapper.text()).toContain(line.value)
    }
  })

  it('states the single-owner model', async () => {
    const wrapper = await mountApp()
    expect(wrapper.text()).toContain('Single owner')
  })
})
