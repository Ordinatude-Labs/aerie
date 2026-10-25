<script setup lang="ts">
import { ref } from 'vue'
import {
  VAlert,
  VBtn,
  VCard,
  VCardText,
  VTextarea,
  VTextField,
} from 'vuetify/components'
import {
  PASSKEY_PURPOSE,
  PasskeyFailure,
  enrolPasskey,
  prfSalt,
  unlockPasskey,
} from '../passkey'
import type { EnrolmentRequest } from '../passkey'
import { fromHex } from '../passkey'

interface SavedEnrolment {
  readonly credentialIdHex: string
  readonly prfSaltHex: string
}

const label = ref<string>('this machine')
const rpId = ref<string>('localhost')
const challengeHex = ref<string>('')
const json = ref<string>('')
const error = ref<string>('')
const busy = ref<boolean>(false)
const savedEnrolment = ref<SavedEnrolment | null>(null)

function messageOf(cause: unknown): string {
  if (cause instanceof PasskeyFailure) {
    return `${cause.code}: ${cause.message}`
  }
  if (cause instanceof Error) {
    return cause.message
  }
  return 'The action failed.'
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value != null
}

function readSavedEnrolment(text: string): SavedEnrolment | null {
  let value: unknown
  try {
    value = JSON.parse(text)
  }
  catch {
    return null
  }
  if (!isRecord(value)) {
    return null
  }
  const credentialIdHex = value.credential_id_hex
  const prfSaltHex = value.prf_salt_hex
  if (typeof credentialIdHex !== 'string' || typeof prfSaltHex !== 'string') {
    return null
  }
  return { credentialIdHex, prfSaltHex }
}

function saveEnrolment(request: EnrolmentRequest): void {
  savedEnrolment.value = {
    credentialIdHex: request.credential_id_hex,
    prfSaltHex: request.prf_salt_hex,
  }
}

async function enrol(): Promise<void> {
  busy.value = true
  error.value = ''
  try {
    const request = await enrolPasskey({
      label: label.value,
      rpId: rpId.value,
      challenge: { purpose: PASSKEY_PURPOSE.ENROL, hex: challengeHex.value },
      prfSalt: prfSalt(),
    })
    saveEnrolment(request)
    json.value = JSON.stringify(request, null, 2)
  }
  catch (cause: unknown) {
    error.value = messageOf(cause)
  }
  finally {
    busy.value = false
  }
}

async function unlock(): Promise<void> {
  busy.value = true
  error.value = ''
  try {
    const pasted = readSavedEnrolment(json.value)
    if (pasted != null) {
      savedEnrolment.value = pasted
    }
    const saved = savedEnrolment.value
    if (saved == null) {
      error.value = 'Paste the enrolment JSON into the text area before you unlock.'
      return
    }
    const request = await unlockPasskey({
      credentialIdHex: saved.credentialIdHex,
      challenge: { purpose: PASSKEY_PURPOSE.UNLOCK, hex: challengeHex.value },
      prfSalt: fromHex(saved.prfSaltHex),
    })
    json.value = JSON.stringify(request, null, 2)
  }
  catch (cause: unknown) {
    error.value = messageOf(cause)
  }
  finally {
    busy.value = false
  }
}

async function copyJson(): Promise<void> {
  error.value = ''
  const clipboard = navigator.clipboard
  if (clipboard == null) {
    error.value = 'This browser does not let the page write to the clipboard.'
    return
  }
  try {
    await clipboard.writeText(json.value)
  }
  catch (cause: unknown) {
    error.value = messageOf(cause)
  }
}
</script>

<template>
  <VCard
    class="mt-6"
    title="Passkey"
    variant="tonal"
  >
    <VCardText>
      <p class="text-body-2 mb-4">
        The hub needs a single-use challenge before each action. Run
        <code>aerie-hub key challenge --purpose enrol --ttl 120</code> for
        enrolment, or <code>aerie-hub key challenge --purpose unlock --ttl 120</code>
        for unlock. Paste the hex output in the challenge field.
      </p>
      <div class="d-flex flex-wrap ga-4">
        <VTextField
          v-model="label"
          data-testid="label"
          density="compact"
          label="Label"
        />
        <VTextField
          v-model="rpId"
          data-testid="rp-id"
          density="compact"
          label="Relying party identifier"
        />
        <VTextField
          v-model="challengeHex"
          data-testid="challenge"
          density="compact"
          label="Challenge hex"
        />
      </div>
      <div class="d-flex flex-wrap ga-2 my-4">
        <VBtn
          :disabled="busy"
          @click="enrol"
        >
          Enrol
        </VBtn>
        <VBtn
          :disabled="busy"
          @click="unlock"
        >
          Unlock
        </VBtn>
        <VBtn
          :disabled="json === ''"
          @click="copyJson"
        >
          Copy JSON
        </VBtn>
      </div>
      <VAlert
        v-if="error !== ''"
        class="mb-4"
        density="compact"
        type="error"
        variant="tonal"
      >
        {{ error }}
      </VAlert>
      <VTextarea
        v-model="json"
        data-testid="json"
        label="JSON for the hub"
        rows="10"
      />
      <p class="text-body-2 mt-4">
        Save the JSON in a file. The file is the only copy of the PRF salt for
        this passkey. Keep the file in a safe place.
      </p>
      <p class="text-body-2">
        For enrolment, save the JSON. Then run
        <code>aerie-hub key passkey-enrol --json &lt;file&gt;</code>.
      </p>
      <p class="text-body-2">
        For unlock, run
        <code>aerie-hub key challenge --purpose unlock --ttl 120</code> and paste
        the hex output. Paste the saved enrolment JSON in the text area. Select
        Unlock. Save the new JSON. Then run
        <code>aerie-hub key passkey-unlock --json &lt;file&gt; --challenge &lt;hex&gt;</code>.
      </p>
    </VCardText>
  </VCard>
</template>
