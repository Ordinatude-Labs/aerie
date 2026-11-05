import { describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import DesktopPanel from '../../desktop/DesktopPanel.vue'
import type { DesktopSessionFactory } from '../../desktop/factory'
import type { DesktopSession, DesktopSessionOptions } from '../../desktop/session'
import SecurityView from '../SecurityView.vue'
import { vuetify } from '../../plugins/vuetify'
import type { AdminClient, AdminDesktop } from '../../api/admin'

const liveDesktop: AdminDesktop = {
  session: 'session-1',
  machine: 'machine-1',
  image: 'debian-xfce',
  display: ':99',
  viewer: 'owner',
  input: false,
  started_at: 1_700_000_000,
}

interface Harness {
  factory: DesktopSessionFactory
  options: DesktopSessionOptions[]
  session: DesktopSession
  emitError: (message: string) => void
}

/** A factory that records the options and hands back a session with spies. */
function harness(): Harness {
  const options: DesktopSessionOptions[] = []
  const session: DesktopSession = {
    sendKey: vi.fn<DesktopSession['sendKey']>(),
    sendPointer: vi.fn<DesktopSession['sendPointer']>(),
    sendPaste: vi.fn<DesktopSession['sendPaste']>(),
    close: vi.fn<DesktopSession['close']>(),
  }
  return {
    factory: (next) => {
      options.push(next)
      return session
    },
    options,
    session,
    emitError: (message) => {
      options.at(-1)?.onError?.(message)
    },
  }
}

function mountPanel(
  factory: DesktopSessionFactory,
  session = 'session-1',
): ReturnType<typeof mount> {
  return mount(DesktopPanel, {
    props: { machine: 'machine-1', session, sessionFactory: factory },
    global: { plugins: [vuetify] },
  })
}

async function enterTicket(
  wrapper: ReturnType<typeof mount>,
  ticket: string,
): Promise<void> {
  await wrapper.get('[data-test="desktop-ticket"] input').setValue(ticket)
}

function machineClient(desktops: AdminDesktop[] = [liveDesktop]): AdminClient {
  return {
    status: () =>
      Promise.resolve({
        version: '9.9.9',
        protocol: '2.0',
        machines: { total: 1, active: 1 },
        jobs: { open: 0 },
        audit: { rows: 0, head_hash: '' },
        fleet_hold: null,
        hub_lease: null,
        database: 'sqlite',
  provider: { running: null, stored: null, restart_needed: false },
      }),
    machines: () =>
      Promise.resolve([
        {
          id: 'machine-1',
          hostname: 'one',
          os: 'linux',
          arch: 'x86_64',
          status: 'active',
          held: null,
          integrity: 'abc',
        },
      ]),
    jobs: () => Promise.resolve([]),
    audit: () => Promise.resolve([]),
    secrets: () => Promise.reject(new Error('this page does not read secrets')),
    captures: () => Promise.reject(new Error('this view does not read the captures')),
    addProvider: () => Promise.reject(new Error('this view does not add providers')),
    teams: () => Promise.resolve([]),
    desktops: () => Promise.resolve(desktops),
  }
}

describe('the desktop panel', () => {
  it('shows the no ticket state and does not open a socket', async () => {
    const hold = harness()
    const wrapper = mountPanel(hold.factory)

    expect(wrapper.find('[data-test="desktop-no-ticket"]').exists()).toBe(true)

    await wrapper.get('[data-test="desktop-connect"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-test="desktop-no-ticket"]').exists()).toBe(true)
    expect(hold.options).toHaveLength(0)
  })

  it('reaches connecting when a ticket is given', async () => {
    const hold = harness()
    const wrapper = mountPanel(hold.factory)

    await enterTicket(wrapper, 'one-time-ticket')
    await wrapper.get('[data-test="desktop-connect"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-test="desktop-connecting"]').exists()).toBe(true)
    expect(hold.options).toHaveLength(1)
    expect(hold.options[0]?.ticket).toBe('one-time-ticket')
    expect(hold.options[0]?.url).toBe(
      `ws://${window.location.host}/admin/desktop/session-1`,
    )
    expect(hold.options[0]?.viewOnly).toBe(true)
    expect(
      (wrapper.get('[data-test="desktop-ticket"] input').element as HTMLInputElement)
        .value,
    ).toBe('')
  })

  it('shows the error text when the connection fails', async () => {
    const hold = harness()
    const wrapper = mountPanel(hold.factory)

    await enterTicket(wrapper, 'one-time-ticket')
    await wrapper.get('[data-test="desktop-connect"]').trigger('click')
    hold.emitError('The ticket is not valid for this session.')
    await flushPromises()

    expect(wrapper.find('[data-test="desktop-error"]').text()).toContain(
      'The ticket is not valid for this session.',
    )
  })

  it('starts with view only on and passes it to the session', async () => {
    const hold = harness()
    const wrapper = mountPanel(hold.factory)

    const toggle = wrapper.get('[data-test="desktop-view-only"] input')
    expect((toggle.element as HTMLInputElement).checked).toBe(true)

    await enterTicket(wrapper, 'one-time-ticket')
    await wrapper.get('[data-test="desktop-connect"]').trigger('click')
    expect(hold.options[0]?.viewOnly).toBe(true)

    await wrapper.get('[data-test="desktop-view-only"] input').setValue(false)
    await enterTicket(wrapper, 'a-second-ticket')
    await wrapper.get('[data-test="desktop-connect"]').trigger('click')

    expect(hold.options[1]?.viewOnly).toBe(false)
  })

  it('pastes the clipboard into the desktop once an input session is connected', async () => {
    const hold = harness()
    const wrapper = mountPanel(hold.factory)

    await enterTicket(wrapper, 'one-time-ticket')
    await wrapper.get('[data-test="desktop-connect"]').trigger('click')
    // The panel reports connected from the first decoded frame.
    hold.options[0]?.onFrame(new Uint8ClampedArray(4), 1, 1)
    await flushPromises()

    // View only is on by default, so the control is not offered at all.
    expect(wrapper.find('[data-test="desktop-paste"]').exists()).toBe(false)

    await wrapper.get('[data-test="desktop-view-only"] input').setValue(false)
    await enterTicket(wrapper, 'a-second-ticket')
    await wrapper.get('[data-test="desktop-connect"]').trigger('click')
    hold.options[1]?.onFrame(new Uint8ClampedArray(4), 1, 1)
    await flushPromises()

    Object.assign(navigator, {
      clipboard: { readText: vi.fn(async () => 'typed elsewhere') },
    })
    await wrapper.get('[data-test="desktop-paste"]').trigger('click')
    await flushPromises()

    expect(hold.session.sendPaste).toHaveBeenCalledWith('typed elsewhere')
  })

  it('offers the open desktop action for a machine with a live session', async () => {
    const wrapper = mount(SecurityView, {
      props: { client: machineClient() },
      global: { plugins: [vuetify] },
    })
    await flushPromises()

    expect(wrapper.get('[data-test="machine-live"]').text()).toBe('Live')
    const action = wrapper.get('[data-test="machine-desktop"]')
    expect(action.text()).toBe('Open desktop')
    expect(action.attributes('disabled')).toBeUndefined()
    expect(wrapper.find('[data-test="desktop-panel"]').exists()).toBe(false)

    await action.trigger('click')

    expect(wrapper.find('[data-test="desktop-panel"]').exists()).toBe(true)
    expect(
      (wrapper.get('[data-test="desktop-session"] input').element as HTMLInputElement)
        .value,
    ).toBe('session-1')
  })

  it('keeps the desktop action disabled without a live session', async () => {
    const wrapper = mount(SecurityView, {
      props: { client: machineClient([]) },
      global: { plugins: [vuetify] },
    })
    await flushPromises()

    expect(wrapper.find('[data-test="machine-live"]').exists()).toBe(false)
    const action = wrapper.get('[data-test="machine-desktop"]')
    expect(action.attributes('disabled')).toBeDefined()
    expect(action.attributes('title')).toContain('aerie-hub desktop open')
  })
})
