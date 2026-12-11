import { describe, expect, it } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import SecretsView from '../SecretsView.vue'
import { vuetify } from '../../plugins/vuetify'
import type { AdminClient, AdminSecrets } from '../../api/admin'

function page(overrides: Partial<AdminSecrets> = {}): AdminSecrets {
  return {
    providers: [
      {
        name: 'vault',
        kind: 'vault',
        enabled: true,
        host: '127.0.0.1:8200',
        path: '',
        allowed_vaults: ['db'],
        allowed_items: [],
        rate_limit_per_min: 30,
        health: { status: 'ok', at: 1_700_000_000, error_class: '', latency_ms: 4 },
      },
    ],
    requests: [
      {
        lease: 'lease-1',
        machine: 'm-1',
        job: 'job-1',
        reference: 'secret://vault/db#password',
        scope: 'fd',
        field: 'AERIE_SECRET_FD',
        subtask: 'sub-1',
        subtask_kind: 'summarize',
        purpose: 'the migration needs the database password',
        requested_at: 1_700_000_000,
        waiting_secs: 12,
      },
    ],
    ...overrides,
  }
}

function fakeClient(secrets: AdminSecrets): AdminClient {
  return {
    status: () => Promise.reject(new Error('the secrets page does not read the status')),
    machines: () => Promise.reject(new Error('the secrets page does not read machines')),
    desktops: () => Promise.reject(new Error('the secrets page does not read desktops')),
    jobs: () => Promise.reject(new Error('the secrets page does not read jobs')),
    audit: () => Promise.reject(new Error('the secrets page does not read the audit log')),
    teams: () => Promise.reject(new Error('the secrets page does not read teams')),
    secrets: () => Promise.resolve(secrets),
    captures: () => Promise.reject(new Error('this view does not read the captures')),
    addProvider: () => Promise.reject(new Error('this view does not add providers')),
  }
}

async function mountView(client: AdminClient): Promise<ReturnType<typeof mount>> {
  const wrapper = mount(SecretsView, {
    props: { client },
    global: { plugins: [vuetify] },
  })
  await flushPromises()
  return wrapper
}

describe('the secrets view', () => {
  it('names the request, its scope, and the command that answers it', async () => {
    const wrapper = await mountView(fakeClient(page()))
    const text = wrapper.text()
    expect(text).toContain('the migration needs the database password')
    expect(text).toContain('m-1')
    expect(text).toContain('job-1')
    expect(wrapper.find('[data-test="secrets-subtask"]').text()).toContain('sub-1')
    expect(wrapper.find('[data-test="secrets-subtask"]').text()).toContain('summarize')
    expect(text).toContain('fd')
    expect(text).toContain('AERIE_SECRET_FD')
    expect(text).toContain('waiting 12 s')
    expect(wrapper.find('[data-test="secrets-allow-command"]').text()).toContain(
      'aerie-hub secret lease allow lease-1 --value-stdin',
    )
    expect(wrapper.find('[data-test="secrets-refuse-command"]').text()).toContain(
      'secret lease refuse lease-1',
    )
  })

  it('says a number of waiting jobs, and that nothing starts until one is answered', async () => {
    const wrapper = await mountView(fakeClient(page()))
    const banner = wrapper.find('[data-test="secrets-waiting"]')
    expect(banner.text()).toContain('1 job is waiting')
    expect(banner.text()).toContain('does not start until somebody answers')
  })

  it('shows each provider with its health and its allowlist', async () => {
    const wrapper = await mountView(fakeClient(page()))
    const row = wrapper.find('[data-test="secrets-provider"]')
    expect(row.text()).toContain('vault')
    expect(row.text()).toContain('127.0.0.1:8200')
    expect(row.text()).toContain('db')
    expect(wrapper.find('[data-test="secrets-health"]').text()).toBe('ok')
  })

  it('has no field that takes a value and no button that answers a request', async () => {
    // The page reads. A field bound to a secret, or a button that answered a request, would hand
    // a tab the value or the permission, which is the write this surface still does not have.
    const wrapper = await mountView(fakeClient(page()))
    expect(wrapper.findAll('input').length).toBe(0)
    // The one control opens a form that needs a setup token issued at the hub's own terminal, so
    // the page on its own can add nothing.
    const buttons = wrapper.findAll('button').map((button) => button.text())
    expect(buttons).toEqual(['Add a provider'])
  })

  it('says what is missing when nothing is waiting and no provider exists', async () => {
    const wrapper = await mountView(fakeClient(page({ providers: [], requests: [] })))
    expect(wrapper.find('[data-test="secrets-none-waiting"]').exists()).toBe(true)
    expect(wrapper.find('[data-test="secrets-no-providers"]').text()).toContain(
      'aerie-hub secret add',
    )
  })

  it('offers the form only when asked, and the page as loaded takes no value', async () => {
    // The list is a read: a tab left open on it can add nothing. The form needs a setup token
    // issued at the hub's own terminal, and it is not even on the page until it is asked for.
    const wrapper = await mountView(fakeClient(page()))
    expect(wrapper.find('[data-test="provider-form"]').exists()).toBe(false)
    await wrapper.find('[data-test="secrets-add"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-test="provider-form"]').exists()).toBe(true)
    expect(wrapper.find('[data-test="provider-token"]').exists()).toBe(true)
    wrapper.unmount()
  })
})
