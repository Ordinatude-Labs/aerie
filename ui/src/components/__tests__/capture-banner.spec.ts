import { afterEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import CaptureBanner from '../CaptureBanner.vue'
import { vuetify } from '../../plugins/vuetify'
import type { AdminCapture, AdminClient } from '../../api/admin'

function capture(overrides: Partial<AdminCapture> = {}): AdminCapture {
  return {
    machine: 'm-1',
    hostname: 'laptop',
    kind: 'screen',
    account: 'ryan',
    started: 1_700_000_000,
    ends: 1_700_000_600,
    seconds_left: 512,
    ...overrides,
  }
}

function client(captures: () => Promise<AdminCapture[]>): AdminClient {
  return {
    status: () => Promise.reject(new Error('the banner does not read the status')),
    machines: () => Promise.reject(new Error('the banner does not read machines')),
    desktops: () => Promise.reject(new Error('the banner does not read desktops')),
    jobs: () => Promise.reject(new Error('the banner does not read jobs')),
    audit: () => Promise.reject(new Error('the banner does not read the audit log')),
    teams: () => Promise.reject(new Error('the banner does not read teams')),
    secrets: () => Promise.reject(new Error('the banner does not read secrets')),
    captures,
    addProvider: () => Promise.reject(new Error('the banner does not add providers')),
  }
}

async function mountBanner(captures: () => Promise<AdminCapture[]>) {
  const wrapper = mount(CaptureBanner, {
    props: { client: client(captures), everyMs: 10_000 },
    global: { plugins: [vuetify] },
  })
  await flushPromises()
  return wrapper
}

afterEach(() => {
  vi.useRealTimers()
})

describe('the capture banner', () => {
  it('says nothing when no machine is capturing', async () => {
    const wrapper = await mountBanner(() => Promise.resolve([]))
    expect(wrapper.find('.capture-banner').exists()).toBe(false)
    wrapper.unmount()
  })

  it('names the machine, the kind, the account, and the consent left', async () => {
    const wrapper = await mountBanner(() => Promise.resolve([capture()]))
    const text = wrapper.find('.capture-banner').text()
    expect(text).toContain('laptop')
    expect(text).toContain('screen')
    expect(text).toContain('ryan')
    expect(text).toContain('8m 32s')
    wrapper.unmount()
  })

  it('counts the machines and not the captures when several are running', async () => {
    const wrapper = await mountBanner(() =>
      Promise.resolve([
        capture(),
        capture({ machine: 'm-2', hostname: 'desktop', kind: 'audio', seconds_left: 20 }),
      ]),
    )
    const text = wrapper.find('.capture-banner').text()
    expect(text).toContain('2 machines are capturing')
    expect(text).toContain('laptop')
    expect(text).toContain('desktop')
    wrapper.unmount()
  })

  it('takes no input and offers no button', async () => {
    // The banner is a report. A control here would be a write on a surface that has none.
    const wrapper = await mountBanner(() => Promise.resolve([capture()]))
    expect(wrapper.find('input').exists()).toBe(false)
    expect(wrapper.find('button').exists()).toBe(false)
    wrapper.unmount()
  })

  it('goes quiet rather than shouting when the read is refused', async () => {
    // A banner that showed an error on every page would train people to ignore the one that
    // matters, so a refusal is an empty banner and not a message about a key.
    const wrapper = await mountBanner(() => Promise.reject(new Error('the hub refused the key')))
    expect(wrapper.find('.capture-banner').exists()).toBe(false)
    expect(wrapper.text()).not.toContain('refused')
    wrapper.unmount()
  })

  it('reads again on its interval, so a banner is current and not a report of the past', async () => {
    vi.useFakeTimers()
    let calls = 0
    const wrapper = mount(CaptureBanner, {
      props: {
        client: client(() => {
          calls += 1
          return Promise.resolve(calls === 1 ? [] : [capture()])
        }),
        everyMs: 1_000,
      },
      global: { plugins: [vuetify] },
    })
    await flushPromises()
    expect(wrapper.find('.capture-banner').exists()).toBe(false)
    await vi.advanceTimersByTimeAsync(1_000)
    await flushPromises()
    expect(wrapper.find('.capture-banner').exists()).toBe(true)
    wrapper.unmount()
  })
})
