import { describe, expect, it } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import SetupView from '../SetupView.vue'
import { vuetify } from '../../plugins/vuetify'
import type { SetupStatus } from '../../api/setup'

/**
 * The page reads the route through `fetch`, so the tests replace it. Every call records its
 * request so a test can ask what the page sent and with which token.
 */
function stub(
  status: SetupStatus,
  answer: (init: RequestInit) => Response,
): { calls: { url: string; init: RequestInit }[] } {
  const calls: { url: string; init: RequestInit }[] = []
  globalThis.fetch = (async (url: string, init: RequestInit = {}) => {
    calls.push({ url: String(url), init })
    if (init.method === undefined || init.method === 'GET') {
      return new Response(JSON.stringify(status), { status: 200 })
    }
    return answer(init)
  }) as unknown as typeof fetch
  return { calls }
}

async function mountPage() {
  const wrapper = mount(SetupView, { global: { plugins: [vuetify] } })
  await flushPromises()
  return wrapper
}

describe('the first-run page', () => {
  it('shows the form while the hub has no owner', async () => {
    stub({ needs_setup: true, has_owner: false, has_provider: false }, () =>
      new Response(JSON.stringify({ ready: true }), { status: 200 }),
    )
    const wrapper = await mountPage()
    expect(wrapper.find('[data-test="setup-form"]').exists()).toBe(true)
    expect(wrapper.find('[data-test="setup-closed"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('says the first run is closed once there is an owner', async () => {
    // The route refuses a second run, and the page must not offer a form the hub will not take.
    stub({ needs_setup: false, has_owner: true, has_provider: true }, () =>
      new Response('{}', { status: 200 }),
    )
    const wrapper = await mountPage()
    expect(wrapper.find('[data-test="setup-form"]').exists()).toBe(false)
    expect(wrapper.find('[data-test="setup-closed"]').text()).toContain('already has an owner')
    wrapper.unmount()
  })

  it('cannot be sent without a token, and sends the token it was given', async () => {
    const { calls } = stub({ needs_setup: true, has_owner: false, has_provider: false }, () =>
      new Response(JSON.stringify({ ready: true }), { status: 200 }),
    )
    const wrapper = await mountPage()
    const submit = wrapper.find('[data-test="setup-submit"]')
    expect(submit.classes().join(' ')).toContain('disabled')

    await wrapper.find('[data-test="setup-password"] input').setValue('a long password 1')
    await wrapper.find('[data-test="setup-token"] input').setValue('the-setup-token')
    await wrapper.find('[data-test="setup-models"] input').setValue('a-model, b-model')
    await wrapper.find('[data-test="setup-submit"]').trigger('click')
    await flushPromises()

    const post = calls.find((call) => call.init.method === 'POST')
    expect(post).toBeDefined()
    const headers = post?.init.headers as Record<string, string>
    expect(headers['X-Aerie-Setup-Token']).toBe('the-setup-token')
    const body = JSON.parse(String(post?.init.body)) as {
      owner: string
      provider: { models: string[]; base_url: string }
    }
    expect(body.owner).toBe('owner')
    expect(body.provider.models).toEqual(['a-model', 'b-model'])
    expect(body.provider.base_url).toBe('https://api.neuralwatt.com/v1')
    expect(wrapper.find('[data-test="setup-ready"]').exists()).toBe(true)
    wrapper.unmount()
  })

  it('shows what the hub refused and keeps the form', async () => {
    stub({ needs_setup: true, has_owner: false, has_provider: false }, () =>
      new Response(
        JSON.stringify({ error: { message: 'that setup token is not usable' } }),
        { status: 401 },
      ),
    )
    const wrapper = await mountPage()
    await wrapper.find('[data-test="setup-password"] input').setValue('a long password 1')
    await wrapper.find('[data-test="setup-token"] input').setValue('stale')
    await wrapper.find('[data-test="setup-submit"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-test="setup-error"]').text()).toContain('not usable')
    expect(wrapper.find('[data-test="setup-form"]').exists()).toBe(true)
    wrapper.unmount()
  })
})
