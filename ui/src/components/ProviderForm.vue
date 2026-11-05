<script setup lang="ts">
/**
 * The form that adds one secret provider.
 *
 * This is the only write on the admin surface, and it is not the surface trusting a browser tab.
 * The submit needs a **setup token**, which `aerie-hub secret setup-token <name> --kind <kind>`
 * prints at the hub's own terminal: the token names the provider and the kind it may create, is
 * single use, and lasts five minutes. So a tab left open, or one somebody else is looking at, can
 * add nothing — somebody where the hub runs has to have typed the command a moment before.
 *
 * The credential is the one thing here that must not linger. The field is wiped when the hub
 * accepts the form, and on any failure the value stays only because throwing it away would make
 * the operator paste it again into a form that is about to fail again.
 */
import { computed, ref } from 'vue'
import {
  VAlert,
  VBtn,
  VSelect,
  VTextarea,
  VTextField,
} from 'vuetify/components'
import type { AdminClient, NewProvider } from '../api/admin'

const props = defineProps<{ client: AdminClient }>()
const emit = defineEmits<{ created: [name: string]; cancel: [] }>()

const name = ref<string>('')
const kind = ref<string>('vault')
const host = ref<string>('')
const path = ref<string>('')
const allow = ref<string>('')
const rateLimit = ref<number>(30)
const credential = ref<string>('')
const setupToken = ref<string>('')
const busy = ref<boolean>(false)
const error = ref<string>('')
const done = ref<string>('')

const kinds = [
  { title: 'HashiCorp Vault or OpenBao', value: 'vault' },
  { title: 'Bitwarden Secrets Manager', value: 'bitwarden' },
  { title: '1Password', value: 'onepassword' },
  { title: 'AWS Secrets Manager', value: 'aws_secrets_manager' },
  { title: 'Azure Key Vault', value: 'azure_key_vault' },
  { title: 'Google Cloud Secret Manager', value: 'gcp_secret_manager' },
  { title: 'KeePass KDBX', value: 'keepass' },
  { title: 'age file', value: 'age' },
  { title: 'local file', value: 'local_file' },
  { title: 'environment variable', value: 'env' },
  { title: 'manual', value: 'manual' },
]

/** A local backend names a file, and a network backend names a host. */
const local = computed<boolean>(() =>
  ['age', 'local_file', 'keepass'].includes(kind.value),
)

/** The form is sendable only when the token and the name are there. */
const sendable = computed<boolean>(
  () => setupToken.value.trim() !== '' && name.value.trim() !== '' && !busy.value,
)

/** Sends the form, and fills in what the hub answered. */
async function submit(): Promise<void> {
  if (!sendable.value) {
    return
  }
  busy.value = true
  error.value = ''
  done.value = ''
  const request: NewProvider = {
    name: name.value.trim(),
    kind: kind.value,
    host: local.value ? '' : host.value.trim(),
    path: local.value ? path.value.trim() : '',
    allowed_vaults: allow.value
      .split(',')
      .map((part) => part.trim())
      .filter((part) => part !== ''),
    rate_limit_per_min: rateLimit.value,
    credential: credential.value,
  }
  try {
    const added = await props.client.addProvider(request, setupToken.value.trim())
    done.value = `${added.name} is added; its first resolve proves the credential.`
    // The credential has been sealed by the hub, so this copy has no reason to stay.
    credential.value = ''
    setupToken.value = ''
    emit('created', added.name)
  } catch (refused) {
    error.value = refused instanceof Error ? refused.message : 'the hub refused the provider'
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <div
    class="provider-form"
    data-test="provider-form"
  >
    <h3>Add a provider</h3>
    <p class="text-body-2 mb-3">
      Run <code>aerie-hub secret setup-token &lt;name&gt; --kind &lt;kind&gt;</code> on the hub and
      paste what it prints. The token names this provider and this kind, is spent once, and lasts
      five minutes.
    </p>
    <VTextField
      v-model="name"
      data-test="provider-name"
      density="compact"
      label="Name"
    />
    <VSelect
      v-model="kind"
      data-test="provider-kind"
      density="compact"
      :items="kinds"
      label="Kind"
    />
    <VTextField
      v-if="!local"
      v-model="host"
      data-test="provider-host"
      density="compact"
      label="Host:port"
    />
    <VTextField
      v-if="local"
      v-model="path"
      data-test="provider-path"
      density="compact"
      label="Absolute path"
    />
    <VTextarea
      v-model="allow"
      data-test="provider-allow"
      density="compact"
      label="Allowed paths, comma separated"
      rows="2"
    />
    <VTextField
      v-model.number="rateLimit"
      data-test="provider-rate"
      density="compact"
      label="Resolutions per minute"
      type="number"
    />
    <VTextField
      v-model="credential"
      data-test="provider-credential"
      density="compact"
      label="Credential"
      type="password"
    />
    <VTextField
      v-model="setupToken"
      data-test="provider-token"
      density="compact"
      label="Setup token"
    />
    <VAlert
      v-if="error !== ''"
      data-test="provider-error"
      density="compact"
      type="error"
      variant="tonal"
    >
      {{ error }}
    </VAlert>
    <VAlert
      v-if="done !== ''"
      data-test="provider-done"
      density="compact"
      type="success"
      variant="tonal"
    >
      {{ done }}
    </VAlert>
    <div class="d-flex ga-2 mt-2">
      <VBtn
        :disabled="!sendable"
        data-test="provider-submit"
        @click="submit"
      >
        Add provider
      </VBtn>
      <VBtn
        variant="text"
        @click="emit('cancel')"
      >
        Cancel
      </VBtn>
    </div>
  </div>
</template>
