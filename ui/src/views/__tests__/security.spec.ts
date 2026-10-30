import { describe, expect, it } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import SecurityView from '../SecurityView.vue'
import { vuetify } from '../../plugins/vuetify'
import type { AdminClient } from '../../api/admin'

function fakeClient(overrides: Partial<AdminClient> = {}): AdminClient {
  return {
    status: () =>
      Promise.resolve({
        version: '9.9.9',
        protocol: '2.0',
        machines: { total: 2, active: 1 },
        jobs: { open: 3 },
        audit: { rows: 4, head_hash: 'abcdef0123456789' },
        fleet_hold: null,
        hub_lease: { holder: 'hub-1', epoch: 2, expires_at: 1_700_000_015 },
        database: 'postgres',
      }),
    machines: () =>
      Promise.resolve([
        {
          id: '11111111-2222-3333-4444-555555555555',
          hostname: 'one',
          os: 'linux',
          arch: 'x86_64',
          status: 'active',
        },
      ]),
    desktops: () => Promise.resolve([]),
    jobs: () =>
      Promise.resolve([
        {
          id: 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee',
          machine: '11111111-2222-3333-4444-555555555555',
          status: 'exited',
          risk_class: 'R0',
          started_at: 1,
          finished_at: 2,
          reason: null,
        },
      ]),
    audit: () =>
      Promise.resolve([
        {
          id: 1,
          ts: 1_700_000_000,
          action: 'job.finished',
          actor: null,
          machine: null,
          detail: {},
        },
      ]),
    ...overrides,
  }
}

async function mountView(client: AdminClient): Promise<ReturnType<typeof mount>> {
  const wrapper = mount(SecurityView, {
    props: { client },
    global: { plugins: [vuetify] },
  })
  await flushPromises()
  return wrapper
}

describe('the security view', () => {
  it('reads the fleet when a client is given', async () => {
    const wrapper = await mountView(fakeClient())
    const text = wrapper.text()
    expect(text).toContain('version 9.9.9')
    expect(text).toContain('machines 1 active of 2')
    expect(text).toContain('jobs open 3')
    expect(text).toContain('no fleet hold')
    expect(wrapper.find('[data-test="admin-machines"]').text()).toContain('one')
    expect(wrapper.find('[data-test="admin-jobs"]').text()).toContain('exited')
    expect(wrapper.find('[data-test="admin-audit"]').text()).toContain('job.finished')
  })

  it('says so when there is no machine or job', async () => {
    const wrapper = await mountView(
      fakeClient({ machines: () => Promise.resolve([]), jobs: () => Promise.resolve([]) }),
    )
    expect(wrapper.text()).toContain('No machine is enrolled.')
    expect(wrapper.text()).toContain('No job is recorded.')
  })

  it('shows a fleet hold with its reason', async () => {
    const wrapper = await mountView(
      fakeClient({
        status: () =>
          Promise.resolve({
            version: '9.9.9',
            protocol: '2.0',
            machines: { total: 0, active: 0 },
            jobs: { open: 0 },
            audit: { rows: 0, head_hash: '' },
            fleet_hold: { reason: 'a stop', since: 1_700_000_000 },
            hub_lease: null,
            database: 'sqlite',
          }),
      }),
    )
    expect(wrapper.text()).toContain('fleet hold: a stop since')
  })

  it('shows the refusal that the hub gave', async () => {
    const wrapper = await mountView(
      fakeClient({
        status: () => Promise.reject(new Error('This key is valid but has no admin role.')),
      }),
    )
    expect(wrapper.find('[data-test="admin-error"]').text()).toContain('admin role')
  })

  it('asks for a key when it has no client and refuses an empty one', async () => {
    const wrapper = mount(SecurityView, { global: { plugins: [vuetify] } })
    await flushPromises()
    expect(wrapper.text()).toContain('Admin key')
    await wrapper.find('[data-test="admin-sign-in"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-test="admin-error"]').text()).toContain(
      'Paste an admin API key first.',
    )
  })
})
