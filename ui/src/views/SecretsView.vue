<script setup lang="ts">
/**
 * The secrets page.
 *
 * Two things an owner needs and cannot get without logging into a machine: which providers
 * this hub can resolve, with the last health of each, and which jobs are waiting for a secret
 * right now.
 *
 * The page does not answer a request, and it does not add a provider. That is deliberate and it
 * is the same rule the rest of this surface follows: the admin routes are reads, because a
 * browser tab is the easiest thing in this system to leave open. A form here would be a write —
 * and the two writes that matter are the ones that hand over a value and the ones that decide
 * where a value may come from. Typing a secret into a page would also mean the value exists in
 * a tab's memory, its history, and whatever the browser does with form fields.
 *
 * So the page shows the command that answers, with the lease identifier filled in. The operator
 * runs it, types the value on standard input, and the audit chain names who allowed it. Nothing
 * about the value reaches this page, and nothing needs to.
 */
import { computed, onMounted, ref } from 'vue'
import {
  VAlert,
  VBanner,
  VBtn,
  VCard,
  VCardText,
  VCardTitle,
  VChip,
  VContainer,
  VProgressCircular,
  VTable,
  VTextField,
} from 'vuetify/components'
import { createHttpAdminClient } from '../api/admin'
import ProviderForm from '../components/ProviderForm.vue'
import type { AdminClient, AdminSecrets, AdminSecretProvider } from '../api/admin'
import { apiConfig } from '../api/config'

const props = defineProps<{ client?: AdminClient }>()

const config = apiConfig()
const tokenInput = ref<string>('')
const client = ref<AdminClient | null>(props.client ?? null)
const secrets = ref<AdminSecrets>({ providers: [], requests: [] })
const busy = ref<boolean>(false)
const error = ref<string>('')
const loaded = ref<boolean>(false)
const adding = ref<boolean>(false)

const needsKey = computed<boolean>(() => props.client == null && client.value == null)
const waiting = computed<number>(() => secrets.value.requests.length)

/** Reloads after the form added a provider, and closes the form. */
async function added(): Promise<void> {
  adding.value = false
  await load()
}

/** Load the page once a client exists. */
async function load(): Promise<void> {
  const reader = client.value
  if (reader == null) {
    return
  }
  busy.value = true
  error.value = ''
  try {
    secrets.value = await reader.secrets()
    loaded.value = true
  } catch (error_) {
    error.value = error_ instanceof Error ? error_.message : 'the secrets read failed'
  } finally {
    busy.value = false
  }
}

/** Use the key that was typed. */
async function useKey(): Promise<void> {
  const token = tokenInput.value.trim()
  if (token === '') {
    error.value = 'Enter an admin API key.'
    return
  }
  client.value = createHttpAdminClient({ baseUrl: config.baseUrl, token })
  tokenInput.value = ''
  await load()
}

/** The chip colour for a health state. */
function healthColour(provider: AdminSecretProvider): string {
  if (!provider.enabled) {
    return 'default'
  }
  const status = provider.health?.status ?? 'unchecked'
  switch (status) {
    case 'ok':
      return 'success'
    case 'refused':
      return 'error'
    default:
      return 'warning'
  }
}

/** The allowlist of a provider, as one line. */
function allowlistText(provider: AdminSecretProvider): string {
  const parts = [...provider.allowed_vaults, ...provider.allowed_items]
  return parts.length === 0 ? 'nothing' : parts.join(', ')
}

/** Where a provider reads from: a host, a path, or neither. */
function whereText(provider: AdminSecretProvider): string {
  if (provider.host !== '') {
    return provider.host
  }
  if (provider.path !== '') {
    return provider.path
  }
  return '—'
}

/** The command that answers one request. */
function allowCommand(lease: string): string {
  return `aerie-hub secret lease allow ${lease} --value-stdin`
}

/** The command that refuses one request. */
function refuseCommand(lease: string): string {
  return `aerie-hub secret lease refuse ${lease} --reason "not this job"`
}

onMounted(load)
</script>

<template>
  <VContainer data-test="secrets-view">
    <VCard>
      <VCardTitle>Secrets</VCardTitle>
      <VCardText>
        <VAlert
          v-if="needsKey"
          type="info"
          variant="tonal"
          data-test="secrets-need-key"
        >
          This page reads the admin surface, which needs an API key with the admin
          role. Issue one with <code>aerie-hub apikey new --admin</code>.
        </VAlert>
        <div
          v-if="needsKey"
          class="d-flex ga-2 align-center mt-3"
        >
          <VTextField
            v-model="tokenInput"
            data-test="secrets-key"
            label="Admin API key"
            density="compact"
            type="password"
            autocomplete="off"
          />
          <VBtn
            data-test="secrets-use-key"
            @click="useKey"
          >
            Use key
          </VBtn>
        </div>

        <VAlert
          v-if="error !== ''"
          type="error"
          variant="tonal"
          class="mt-3"
          data-test="secrets-error"
        >
          {{ error }}
        </VAlert>

        <VProgressCircular
          v-if="busy"
          indeterminate
          class="mt-3"
          data-test="secrets-busy"
        />

        <VBanner
          v-if="loaded && waiting > 0"
          color="warning"
          icon="mdi-lock-question"
          class="mt-3"
          data-test="secrets-waiting"
        >
          {{ waiting }} {{ waiting === 1 ? 'job is' : 'jobs are' }} waiting for a
          secret. The job does not start until somebody answers.
        </VBanner>

        <section class="mt-6">
          <h2 class="text-h6">
            Waiting for an answer
          </h2>
          <p
            v-if="loaded && waiting === 0"
            class="text-body-2 text-medium-emphasis"
            data-test="secrets-none-waiting"
          >
            Nothing is waiting.
          </p>
          <VCard
            v-for="request in secrets.requests"
            :key="request.lease"
            variant="outlined"
            class="mt-3"
            data-test="secrets-request"
          >
            <VCardText>
              <p
                class="text-body-1"
                data-test="secrets-purpose"
              >
                {{ request.purpose }}
              </p>
              <p class="text-body-2 text-medium-emphasis">
                {{ request.machine }} · job {{ request.job }} ·
                <strong>{{ request.scope }}</strong>
                <template v-if="request.field !== ''">
                  as <code>{{ request.field }}</code>
                </template>
                · waiting {{ request.waiting_secs }} s
              </p>
              <p
                v-if="request.subtask"
                class="text-body-2"
                data-test="secrets-subtask"
              >
                Asked by subtask <code>{{ request.subtask }}</code>
                <template v-if="request.subtask_kind">
                  ({{ request.subtask_kind }})
                </template>
              </p>
              <p
                v-if="request.reference !== ''"
                class="text-body-2"
              >
                reference: <code>{{ request.reference }}</code>
              </p>
              <p class="text-body-2 mt-3">
                This page does not take the value. Run one of these where the value
                is, and pipe it on standard input:
              </p>
              <pre
                class="text-body-2"
                data-test="secrets-allow-command"
              >{{ allowCommand(request.lease) }}</pre>
              <pre
                class="text-body-2"
                data-test="secrets-refuse-command"
              >{{ refuseCommand(request.lease) }}</pre>
            </VCardText>
          </VCard>
        </section>

        <section class="mt-8">
          <h2 class="text-h6">
            Providers
          </h2>
          <p
            v-if="loaded && secrets.providers.length === 0"
            class="text-body-2 text-medium-emphasis"
            data-test="secrets-no-providers"
          >
            No provider. One is added with <code>aerie-hub secret add</code>, or here
            with a setup token.
          </p>
          <VTable
            v-if="secrets.providers.length > 0"
            density="compact"
            data-test="secrets-providers"
          >
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Kind</th>
                <th scope="col">Where</th>
                <th scope="col">Allowed</th>
                <th scope="col">Health</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="provider in secrets.providers"
                :key="provider.name"
                data-test="secrets-provider"
              >
                <td>{{ provider.name }}</td>
                <td>{{ provider.kind }}</td>
                <td>{{ whereText(provider) }}</td>
                <td>{{ allowlistText(provider) }}</td>
                <td>
                  <VChip
                    :color="healthColour(provider)"
                    size="small"
                    data-test="secrets-health"
                  >
                    {{ provider.enabled ? (provider.health?.status ?? 'unchecked') : 'disabled' }}
                  </VChip>
                </td>
              </tr>
            </tbody>
          </VTable>
          <VBtn
            v-if="loaded && !adding"
            class="mt-3"
            data-test="secrets-add"
            variant="tonal"
            @click="adding = true"
          >
            Add a provider
          </VBtn>
          <ProviderForm
            v-if="adding && client != null"
            class="mt-3"
            :client="client"
            @created="added"
            @cancel="adding = false"
          />
        </section>
      </VCardText>
    </VCard>
  </VContainer>
</template>
