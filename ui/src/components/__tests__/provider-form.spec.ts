import { describe, expect, it } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import ProviderForm from '../ProviderForm.vue'
import { vuetify } from '../../plugins/vuetify'
import type { AddedProvider, AdminClient, NewProvider } from '../../api/admin'

function client(
  add: (request: NewProvider, token: string) => Promise<AddedProvider>,
): AdminClient {
  return {
    status: () => Promise.reject(new Error('the form does not read the status')),
    machines: () => Promise.reject(new Error('the form does not read machines')),
    desktops: () => Promise.reject(new Error('the form does not read desktops')),
    jobs: () => Promise.reject(new Error('the form does not read jobs')),
    audit: () => Promise.reject(new Error('the form does not read the audit log')),
    teams: () => Promise.reject(new Error('the form does not read teams')),
    secrets: () => Promise.reject(new Error('the form does not read the providers')),
    captures: () => Promise.reject(new Error('the form does not read captures')),
    addProvider: add,
  }
}

function added(name: string): AddedProvider {
  return {
    name,
    kind: 'vault',
    enabled: true,
    host: '127.0.0.1:8200',
    path: '',
    allowed_vaults: ['db'],
    allowed_items: [],
    rate_limit_per_min: 30,
  }
}

async function mountForm(add: (request: NewProvider, token: string) => Promise<AddedProvider>) {
  const wrapper = mount(ProviderForm, {
    props: { client: client(add) },
    global: { plugins: [vuetify] },
  })
  await flushPromises()
  return wrapper
}

describe('the provider form', () => {
  it('cannot be sent without a setup token', async () => {
    // The token is the whole control: a tab on its own must not be able to add a provider, so a
    // name and a credential without a token send nothing.
    let calls = 0
    const wrapper = await mountForm(() => {
      calls += 1
      return Promise.resolve(added('vault'))
    })
    await wrapper.find('[data-test="provider-name"] input').setValue('vault')
    const submit = wrapper.find('[data-test="provider-submit"]')
    expect(submit.classes().join(' ')).toContain('disabled')
    await submit.trigger('click')
    await flushPromises()
    expect(calls).toBe(0)
    expect(wrapper.emitted('created')).toBeUndefined()
    wrapper.unmount()
  })

  it('sends what was typed, with the token, and wipes the credential afterwards', async () => {
    const seen: { request?: NewProvider; token?: string } = {}
    const wrapper = await mountForm((request, token) => {
      seen.request = request
      seen.token = token
      return Promise.resolve(added('vault'))
    })
    const type = async (selector: string, value: string) => {
      await wrapper.find(`[data-test="${selector}"] input, [data-test="${selector}"] textarea`).setValue(value)
    }
    await type('provider-name', 'vault')
    await type('provider-host', '127.0.0.1:8200')
    await type('provider-allow', 'db, apps')
    await type('provider-credential', 's.a-token')
    await type('provider-token', 'the-setup-token')
    await wrapper.find('[data-test="provider-submit"]').trigger('click')
    await flushPromises()

    expect(seen.token).toBe('the-setup-token')
    expect(seen.request?.name).toBe('vault')
    expect(seen.request?.kind).toBe('vault')
    expect(seen.request?.host).toBe('127.0.0.1:8200')
    expect(seen.request?.allowed_vaults).toEqual(['db', 'apps'])
    expect(seen.request?.credential).toBe('s.a-token')
    expect(wrapper.emitted('created')?.[0]).toEqual(['vault'])
    // The hub sealed the credential, so this copy has no reason to stay on the page.
    const credential = wrapper.find('[data-test="provider-credential"] input')
      .element as HTMLInputElement
    expect(credential.value).toBe('')
    const token = wrapper.find('[data-test="provider-token"] input')
      .element as HTMLInputElement
    expect(token.value).toBe('')
    wrapper.unmount()
  })

  it('shows the hub’s refusal and keeps the form usable', async () => {
    const wrapper = await mountForm(() =>
      Promise.reject(new Error('that setup token is not usable: it has expired')),
    )
    await wrapper.find('[data-test="provider-name"] input').setValue('vault')
    await wrapper.find('[data-test="provider-token"] input').setValue('stale')
    await wrapper.find('[data-test="provider-submit"]').trigger('click')
    await flushPromises()
    const error = wrapper.find('[data-test="provider-error"]')
    expect(error.exists()).toBe(true)
    expect(error.text()).toContain('not usable')
    expect(wrapper.emitted('created')).toBeUndefined()
    wrapper.unmount()
  })

  it('asks for a path instead of a host for a local backend', async () => {
    // A local backend reads a file; asking for a host would let a form be filled in with the
    // wrong shape and be refused by the store.
    const wrapper = await mountForm(() => Promise.resolve(added('keys')))
    expect(wrapper.find('[data-test="provider-host"]').exists()).toBe(true)
    const select = wrapper.findComponent({ name: 'VSelect' })
    await select.vm.$emit('update:modelValue', 'keepass')
    await flushPromises()
    expect(wrapper.find('[data-test="provider-host"]').exists()).toBe(false)
    expect(wrapper.find('[data-test="provider-path"]').exists()).toBe(true)
    wrapper.unmount()
  })
})
