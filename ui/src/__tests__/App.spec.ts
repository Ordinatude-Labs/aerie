import { describe, expect, it } from 'vitest'
import { mount } from '@vue/test-utils'
import App from '../App.vue'
import { vuetify } from '../plugins/vuetify'
import { phaseStatus } from '../status'
import { router, routes } from '../router'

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

  it('offers a way into every page the router serves', async () => {
    // A page nobody can reach is a page nobody uses, and the rule is about the router rather
    // than a list written twice: every route without a parameter needs a link in the bar.
    const wrapper = await mountApp()
    const links = wrapper.findAll('a').map((link) => link.attributes('href') ?? '')
    for (const route of routes) {
      if (route.path.includes(':') || route.meta?.firstRun === true) {
        // A route with a parameter is reached from the page that owns it, and the first-run page
        // is reached once, by an address the hub prints rather than by a link.
        continue
      }
      expect(links).toContain(route.path)
    }
  })

  it('states the single-owner model', async () => {
    const wrapper = await mountApp()
    expect(wrapper.text()).toContain('Single owner')
  })

  it('marks itself a web preview and names the native desktop as the primary client', async () => {
    const wrapper = await mountApp()
    const banner = wrapper.find('[data-test="web-preview-banner"]')
    expect(banner.exists()).toBe(true)
    expect(banner.text()).toContain('Web preview')
    expect(banner.text()).toContain('native desktop app is the primary client')
    expect(banner.text()).toContain('usage limits')
    expect(banner.text()).toContain('safety holds')
    expect(wrapper.find('[data-test="web-preview-desktop-link"]').attributes('href')).toContain(
      'docs/operations/desktop-app.md',
    )
  })

  it('says limits are managed from the desktop app or CLI', async () => {
    const wrapper = await mountApp()
    const limits = wrapper.find('[data-test="limits"]')
    expect(limits.exists()).toBe(true)
    expect(limits.find('[data-test="limits-managed"]').text()).toContain(
      'managed from the desktop app or CLI',
    )
    expect(limits.find('[data-test="limits-desktop-link"]').attributes('href')).toContain(
      'docs/operations/desktop-app.md',
    )
  })
})
