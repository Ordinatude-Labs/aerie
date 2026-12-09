import { describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import LabView from '../LabView.vue'
import { vuetify } from '../../plugins/vuetify'
import { createHttpLabClient } from '../../api/lab'
import type { LabClient, LabResource, LabSnapshot, LabState } from '../../api/lab'

function resource(overrides: Partial<LabResource> = {}): LabResource {
  return {
    id: 'resource-1',
    kind: 'build_server',
    name: 'build-01',
    labels: 'linux, x86_64',
    owner: 'Ada',
    access_path: 'ssh://build-01.lab.test',
    snapshot_baseline: 'image:build-2024-01',
    config_hash: 'sha256:abcdef0123456789',
    status: 'ready',
    machine: 'machine-1',
    secret: 'vault:build-key',
    enforced: true,
    gateway: {
      configured: false,
      adapter: 'none',
      detail: 'no gateway adapter configured',
    },
    lock: { state: 'unlocked', owner: '', until: 0 },
    ...overrides,
  }
}

function snapshot(overrides: Partial<LabSnapshot> = {}): LabSnapshot {
  return {
    id: 'snapshot-1',
    label: 'build-2024-01',
    hash: 'sha256:fedcba9876543210',
    operator: 'Ada',
    recorded_at: 1_700_000_000,
    baseline: true,
    baseline_at: 1_700_000_100,
    ...overrides,
  }
}

function lab(overrides: Partial<LabState> = {}): LabState {
  return {
    on: true,
    hidden: false,
    kinds: ['build_server', 'test_vm', 'appliance', 'network_unit', 'shared_directory'],
    statuses: ['ready', 'maintenance', 'retired'],
    resources: [resource()],
    evidence: [],
    snapshots: [],
    message: '',
    ...overrides,
  }
}

function reply(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  })
}

function clientWith(fetchImpl: typeof fetch): LabClient {
  return createHttpLabClient({ baseUrl: '', fetchImpl })
}

function mountView(client: LabClient): ReturnType<typeof mount> {
  return mount(LabView, {
    props: { client },
    global: { plugins: [vuetify] },
  })
}

describe('the lab view', () => {
  it('shows a spinner while the read is in flight', async () => {
    let release: (response: Response) => void = () => {}
    const pending = new Promise<Response>((resolve) => {
      release = resolve
    })
    const fetchMock = vi.fn(() => pending)
    const wrapper = mountView(clientWith(fetchMock as unknown as typeof fetch))
    await flushPromises()
    expect(wrapper.find('[data-test="lab-busy"]').exists()).toBe(true)

    release(reply(lab()))
    await flushPromises()
    expect(wrapper.find('[data-test="lab-busy"]').exists()).toBe(false)
    expect(wrapper.find('[data-test="lab-resource"]').text()).toContain('build-01')
  })

  it('reads the loopback GET /lab route', async () => {
    const fetchMock = vi.fn(() => Promise.resolve(reply(lab())))
    const wrapper = mountView(clientWith(fetchMock as unknown as typeof fetch))
    await flushPromises()
    expect(fetchMock).toHaveBeenCalledWith('/lab', expect.objectContaining({ method: 'GET' }))
    expect(wrapper.text()).toContain('Ada')
  })

  it('says how a resource is added when the lab is empty', async () => {
    const message = 'The lab is empty; add a resource with `aerie-hub lab add`.'
    const fetchMock = vi.fn(() =>
      Promise.resolve(reply(lab({ resources: [], message }))),
    )
    const wrapper = mountView(clientWith(fetchMock as unknown as typeof fetch))
    await flushPromises()
    expect(wrapper.find('[data-test="lab-empty"]').text()).toContain('aerie-hub lab add')
  })

  it('shows the hub sentence when a write is refused', async () => {
    const refusal =
      'resource build-01 is held by alice until 1700003600; only alice releases it before then, or it ends'
    const fetchMock = vi.fn((_url: string, init?: RequestInit) => {
      if (init?.method === 'POST') {
        return Promise.resolve(
          reply(
            { error: { message: refusal, type: 'aerie_error', code: 'invalid_request' } },
            400,
          ),
        )
      }
      return Promise.resolve(reply(lab()))
    })
    const wrapper = mountView(clientWith(fetchMock as unknown as typeof fetch))
    await flushPromises()
    await wrapper.find('[data-test="lab-lock"]').trigger('click')
    await flushPromises()
    expect(fetchMock).toHaveBeenCalledWith(
      '/lab',
      expect.objectContaining({ method: 'POST' }),
    )
    expect(wrapper.find('[data-test="lab-error"]').text()).toContain('held by alice')
  })

  it('says a lock on something that is not a machine refuses no job', async () => {
    const fetchMock = vi.fn(() =>
      Promise.resolve(
        reply(
          lab({
            resources: [
              resource({
                kind: 'shared_directory',
                name: 'scratch',
                machine: '',
                access_path: '/srv/lab/scratch',
                enforced: false,
              }),
            ],
          }),
        ),
      ),
    )
    const wrapper = mountView(clientWith(fetchMock as unknown as typeof fetch))
    await flushPromises()
    expect(wrapper.find('[data-test="lab-refuses-work"]').text()).toContain('refuses no job')
  })

  it('says no gateway adapter is configured for a resource', async () => {
    const fetchMock = vi.fn(() => Promise.resolve(reply(lab())))
    const wrapper = mountView(clientWith(fetchMock as unknown as typeof fetch))
    await flushPromises()
    expect(wrapper.find('[data-test="lab-gateway"]').text()).toBe(
      'no gateway adapter configured',
    )
    wrapper.unmount()
  })

  it('shows a locked resource with its holder and end', async () => {
    const fetchMock = vi.fn(() =>
      Promise.resolve(
        reply(
          lab({
            resources: [
              resource({
                lock: { state: 'held', owner: 'alice', until: 1_700_003_600 },
              }),
            ],
          }),
        ),
      ),
    )
    const wrapper = mountView(clientWith(fetchMock as unknown as typeof fetch))
    await flushPromises()
    const row = wrapper.find('[data-test="lab-resource"]')
    expect(row.find('[data-test="lab-lock-state"]').text()).toBe('held')
    expect(row.find('[data-test="lab-lock-owner"]').text()).toBe('alice')
    expect(row.find('[data-test="lab-lock-until"]').text()).not.toBe('—')
    expect(row.text()).toContain('2023-11-14')
  })

  it('shows the recorded baseline and snapshot records of a resource', async () => {
    const fetchMock = vi.fn(() =>
      Promise.resolve(
        reply(
          lab({
            snapshots: [
              snapshot(),
              snapshot({
                id: 'snapshot-2',
                label: 'build-2023-12',
                hash: 'sha256:0123456789abcdef',
                operator: 'Grace',
                baseline: false,
                baseline_at: 0,
              }),
            ],
          }),
        ),
      ),
    )
    const wrapper = mountView(clientWith(fetchMock as unknown as typeof fetch))
    await flushPromises()
    expect(wrapper.find('[data-test="lab-baseline"]').text()).toBe('image:build-2024-01')

    await wrapper.find('[data-test="lab-evidence-button"]').trigger('click')
    await flushPromises()
    const rows = wrapper.findAll('[data-test="lab-snapshot"]')
    expect(rows).toHaveLength(2)
    expect(rows[0]?.text()).toContain('build-2024-01')
    expect(rows[0]?.text()).toContain('sha256:fedcba9876543210')
    expect(rows[0]?.find('[data-test="lab-snapshot-baseline"]').text()).toContain('baseline')
    expect(rows[1]?.find('[data-test="lab-snapshot-baseline"]').text()).toBe('—')
    wrapper.unmount()
  })

  it('says so when the hub answers without snapshot records', async () => {
    const answer = lab()
    delete answer.snapshots
    const fetchMock = vi.fn(() => Promise.resolve(reply(answer)))
    const wrapper = mountView(clientWith(fetchMock as unknown as typeof fetch))
    await flushPromises()
    await wrapper.find('[data-test="lab-evidence-button"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-test="lab-no-snapshot-support"]').text()).toContain(
      'without snapshot records',
    )
    wrapper.unmount()
  })
})
