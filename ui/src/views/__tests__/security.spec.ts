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
        provider: { running: null, stored: null, restart_needed: false },
      }),
    machines: () =>
      Promise.resolve([
        {
          id: '11111111-2222-3333-4444-555555555555',
          hostname: 'one',
          os: 'linux',
          arch: 'x86_64',
          status: 'active',
          held: null,
          integrity: 'abcdef0123456789',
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
          network_policy: 'none',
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
    secrets: () => Promise.reject(new Error('this page does not read secrets')),
    captures: () => Promise.reject(new Error('this view does not read the captures')),
    addProvider: () => Promise.reject(new Error('this view does not add providers')),
    teams: () => Promise.resolve([]),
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
            provider: { running: null, stored: null, restart_needed: false },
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

  it('raises a quarantined machine as an alert and shows its hold and integrity', async () => {
    const wrapper = await mountView(
      fakeClient({
        machines: () =>
          Promise.resolve([
            {
              id: 'm-1',
              hostname: 'one',
              os: 'linux',
              arch: 'x86_64',
              status: 'quarantined',
              held: { reason: 'disk full', since: 1_700_000_000 },
              integrity: 'abcdef0123456789',
            },
            {
              id: 'm-2',
              hostname: 'two',
              os: 'linux',
              arch: 'x86_64',
              status: 'active',
              held: null,
              integrity: '',
            },
          ]),
      }),
    )
    const alerts = wrapper.find('[data-test="admin-alerts"]').text()
    expect(alerts).toContain('Machine quarantined')
    expect(alerts).toContain('Machine stopped')
    expect(alerts).toContain('No integrity baseline')
    expect(wrapper.find('[data-test="admin-alerts"]').findAll('[data-test="admin-alert"]')).toHaveLength(3)
    expect(wrapper.find('[data-test="machine-hold"]').text()).toBe('disk full')
    expect(wrapper.find('[data-test="machine-integrity"]').text()).toBe('abcdef01')
  })

  it('shows the running process and the egress policy of each job', async () => {
    const wrapper = await mountView(
      fakeClient({
        jobs: () =>
          Promise.resolve([
            {
              id: 'j-1',
              machine: '11111111-2222-3333-4444-555555555555',
              status: 'running',
              risk_class: 'R1',
              network_policy: 'allowlist',
              started_at: 1,
              finished_at: null,
              reason: null,
            },
            {
              id: 'j-2',
              machine: '11111111-2222-3333-4444-555555555555',
              status: 'exited',
              risk_class: 'R0',
              network_policy: 'none',
              started_at: 1,
              finished_at: 2,
              reason: null,
            },
          ]),
      }),
    )
    expect(wrapper.find('[data-test="admin-processes"]').text()).toContain('j-1')
    expect(wrapper.find('[data-test="admin-egress"]').text()).toContain('allowlist: 1 job')
    expect(wrapper.find('[data-test="admin-egress"]').text()).toContain('none: 1 job')
    expect(wrapper.find('[data-test="machine-running"]').text()).toBe('1')
    expect(wrapper.find('[data-test="admin-alerts"]').text()).toContain('1 job running')
  })

  it('says when a stored provider is not the one in use', async () => {
    // The chat path takes its endpoint once at startup. A provider added afterwards is stored and
    // not used, and a page that showed only the stored one would be telling a person that the hub
    // answers with something it is not answering with.
    const client = fakeClient({
      status: () =>
        Promise.resolve({
          version: '9.9.9',
          protocol: '2.3',
          machines: { total: 2, active: 1 },
          jobs: { open: 3 },
          audit: { rows: 4, head_hash: 'abcdef0123456789' },
          fleet_hold: null,
          hub_lease: null,
          database: 'postgres',
          provider: {
            running: { base_url: 'https://old.example.test/v1', model: 'old-model' },
            stored: {
              name: 'neuralwatt',
              base_url: 'https://api.example.test/v1',
              model: 'a-model',
            },
            restart_needed: true,
          },
        }),
    })
    const wrapper = await mountView(client)
    const notice = wrapper.find('[data-test="admin-provider-restart"]')
    expect(notice.exists()).toBe(true)
    expect(notice.text()).toContain('neuralwatt')
    expect(notice.text()).toContain('old-model')
    expect(notice.text()).toContain('Restart')
    wrapper.unmount()
  })
})
