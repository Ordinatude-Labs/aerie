import { describe, expect, it } from 'vitest'
import { mount } from '@vue/test-utils'
import App from '../App.vue'
import { vuetify } from '../plugins/vuetify'
import { phaseStatus } from '../status'

describe('App', () => {
  it('names the product', () => {
    const wrapper = mount(App, { global: { plugins: [vuetify] } })
    expect(wrapper.text()).toContain('Aerie')
  })

  it('shows every status line', () => {
    const wrapper = mount(App, { global: { plugins: [vuetify] } })
    for (const line of phaseStatus) {
      expect(wrapper.text()).toContain(line.value)
    }
  })

  it('states the single-owner model', () => {
    const wrapper = mount(App, { global: { plugins: [vuetify] } })
    expect(wrapper.text()).toContain('Single owner')
  })
})
