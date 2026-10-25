import { afterEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { VTextarea } from 'vuetify/components'
import PasskeyPanel from '../components/PasskeyPanel.vue'
import { vuetify } from '../plugins/vuetify'
import {
  CHALLENGE_HEX,
  CREDENTIAL_ID_HEX,
  P256_SPKI_HEX,
  PRF_OUTPUT_HEX,
  TestAttestationResponse,
  TestPublicKeyCredential,
  arrayBufferOfHex,
} from './passkeyFixtures'
import { fromHex } from '../passkey/encoding'

type CreateSignature = (
  options: CredentialCreationOptions,
) => Promise<Credential | null>

type GetSignature = (
  options: CredentialRequestOptions,
) => Promise<Credential | null>

function credential(): TestPublicKeyCredential {
  return new TestPublicKeyCredential(
    fromHex(CREDENTIAL_ID_HEX),
    new TestAttestationResponse(arrayBufferOfHex(P256_SPKI_HEX)),
    {
      prf: {
        enabled: true,
        results: { first: arrayBufferOfHex(PRF_OUTPUT_HEX) },
      },
    },
  )
}

function stubCredentials(): void {
  const create = vi.fn<CreateSignature>()
  const get = vi.fn<GetSignature>()
  create.mockResolvedValue(credential())
  vi.stubGlobal('navigator', { credentials: { create, get } })
}

function mountPanel(): ReturnType<typeof mount> {
  return mount(PasskeyPanel, { global: { plugins: [vuetify] } })
}

async function clickButton(
  wrapper: ReturnType<typeof mount>,
  text: string,
): Promise<void> {
  const button = wrapper.findAll('button').find((item) => item.text() === text)
  if (button == null) {
    throw new Error(`the panel has no button named ${text}`)
  }
  await button.trigger('click')
  await flushPromises()
}

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('PasskeyPanel', () => {
  it('renders the three actions and the recovery instructions', () => {
    stubCredentials()
    const wrapper = mountPanel()

    expect(wrapper.text()).toContain('Passkey')
    expect(wrapper.text()).toContain('Enrol')
    expect(wrapper.text()).toContain('Unlock')
    expect(wrapper.text()).toContain('Copy JSON')
    expect(wrapper.text()).toContain('Save the JSON in a file.')
    expect(wrapper.text()).toContain('aerie-hub key passkey-unlock')
  })

  it('shows an empty JSON text area at the start', () => {
    stubCredentials()
    const wrapper = mountPanel()

    expect(wrapper.getComponent(VTextarea).props('modelValue')).toBe('')
  })

  it('keeps the text area empty when an action fails', async () => {
    stubCredentials()
    const wrapper = mountPanel()

    await clickButton(wrapper, 'Enrol')

    expect(wrapper.text()).toContain('challenge_invalid')
    expect(wrapper.getComponent(VTextarea).props('modelValue')).toBe('')
  })

  it('fills the text area after a successful enrolment', async () => {
    stubCredentials()
    const wrapper = mountPanel()

    await wrapper.get('[data-testid="challenge"] input').setValue(CHALLENGE_HEX)
    await clickButton(wrapper, 'Enrol')

    const shown = wrapper.getComponent(VTextarea).props('modelValue')
    expect(typeof shown).toBe('string')
    expect(shown).toContain('"rp_id": "localhost"')
    expect(shown).toContain(`"credential_id_hex": "${CREDENTIAL_ID_HEX}"`)
  })
})
