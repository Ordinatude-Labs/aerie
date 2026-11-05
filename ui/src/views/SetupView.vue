<script setup lang="ts">
/**
 * The first-run page.
 *
 * A hub with no owner serves nothing. This is how one gets an owner and the model endpoint it
 * answers with, without reading the documentation and typing three commands in the right order.
 *
 * The page is reachable before the hub has any account, so it cannot be protected by a key that
 * does not exist yet. What protects it is the token the hub prints when it starts — the same
 * pattern the provider form uses, for the same reason: a person who can read the hub's terminal is
 * a person who may decide this. It is single use and lasts five minutes, and a hub that has been
 * set up prints none at all.
 */
import { computed, onMounted, ref } from 'vue'
import {
  VAlert,
  VBtn,
  VCard,
  VCardText,
  VCardTitle,
  VContainer,
  VSelect,
  VTextField,
} from 'vuetify/components'
import { apiConfig } from '../api/config'
import { completeSetup, setupStatus } from '../api/setup'
import type { SetupStatus } from '../api/setup'

const config = apiConfig()
const status = ref<SetupStatus | null>(null)
const owner = ref<string>('owner')
const password = ref<string>('')
const workspace = ref<string>('')
const token = ref<string>('')
const providerName = ref<string>('neuralwatt')
const providerKind = ref<string>('openai-compatible')
const baseUrl = ref<string>('https://api.neuralwatt.com/v1')
const models = ref<string>('')
const apiKey = ref<string>('')
const busy = ref<boolean>(false)
const error = ref<string>('')
const ready = ref<boolean>(false)

const kinds = [
  { title: 'OpenAI-compatible endpoint', value: 'openai-compatible' },
  { title: 'Ollama', value: 'ollama' },
  { title: 'NeuralWatt', value: 'neuralwatt' },
]

/** The form is sendable when the two facts only a person has are there. */
const sendable = computed<boolean>(
  () => token.value.trim() !== '' && password.value !== '' && !busy.value,
)

/** Reads whether this hub needs setting up. */
async function load(): Promise<void> {
  try {
    status.value = await setupStatus(config.baseUrl)
  } catch {
    status.value = null
    error.value = 'The hub did not answer; is it running?'
  }
}

/** Sends the first run. */
async function submit(): Promise<void> {
  if (!sendable.value) {
    return
  }
  busy.value = true
  error.value = ''
  try {
    await completeSetup(
      config.baseUrl,
      {
        owner: owner.value.trim(),
        password: password.value,
        workspace: workspace.value.trim(),
        provider: {
          name: providerName.value.trim(),
          kind: providerKind.value,
          base_url: baseUrl.value.trim(),
          models: models.value
            .split(',')
            .map((model) => model.trim())
            .filter((model) => model !== ''),
          api_key: apiKey.value,
        },
      },
      token.value.trim(),
    )
    ready.value = true
    token.value = ''
    apiKey.value = ''
    password.value = ''
    await load()
  } catch (refused) {
    error.value = refused instanceof Error ? refused.message : 'the hub refused the first run'
  } finally {
    busy.value = false
  }
}

onMounted(() => {
  void load()
})
</script>

<template>
  <VContainer data-test="setup-view">
    <VCard>
      <VCardTitle>Set up Aerie</VCardTitle>
      <VCardText>
        <VAlert
          v-if="ready"
          data-test="setup-ready"
          type="success"
          variant="tonal"
        >
          The hub is set up. <a href="/">Go to the status page</a>.
        </VAlert>
        <VAlert
          v-else-if="status != null && !status.needs_setup"
          data-test="setup-closed"
          type="info"
          variant="tonal"
        >
          This hub already has an owner, so the first run is closed. Sign in with the
          account you created.
        </VAlert>
        <div
          v-else-if="status != null"
          data-test="setup-form"
        >
          <VAlert
            type="info"
            variant="tonal"
            class="mb-4"
          >
            Paste the token the hub printed when it started. It works once, for five
            minutes, and it is the only thing between this page and anybody who can
            reach the port.
          </VAlert>
          <VTextField
            v-model="owner"
            data-test="setup-owner"
            density="compact"
            label="Owner account"
          />
          <VTextField
            v-model="password"
            data-test="setup-password"
            density="compact"
            label="Owner password"
            type="password"
          />
          <VTextField
            v-model="workspace"
            data-test="setup-workspace"
            density="compact"
            label="Workspace name (default: Default)"
          />
          <VTextField
            v-model="token"
            data-test="setup-token"
            density="compact"
            label="Setup token"
          />
          <h3 class="text-subtitle-1 mt-4">
            The model endpoint
          </h3>
          <VTextField
            v-model="providerName"
            data-test="setup-provider-name"
            density="compact"
            label="Provider name"
          />
          <VSelect
            v-model="providerKind"
            data-test="setup-provider-kind"
            density="compact"
            :items="kinds"
            label="Kind"
          />
          <VTextField
            v-model="baseUrl"
            data-test="setup-base-url"
            density="compact"
            hint="https, or http to a loopback address"
            label="Base URL"
          />
          <VTextField
            v-model="models"
            data-test="setup-models"
            density="compact"
            label="Models, comma separated"
          />
          <VTextField
            v-model="apiKey"
            data-test="setup-api-key"
            density="compact"
            label="API key"
            type="password"
          />
          <VAlert
            v-if="error !== ''"
            class="mt-3"
            data-test="setup-error"
            type="error"
            variant="tonal"
          >
            {{ error }}
          </VAlert>
          <div class="d-flex ga-2 mt-3">
            <VBtn
              :disabled="!sendable"
              data-test="setup-submit"
              @click="submit"
            >
              Set up this hub
            </VBtn>
          </div>
        </div>
        <VAlert
          v-else-if="error !== ''"
          data-test="setup-error"
          type="error"
          variant="tonal"
        >
          {{ error }}
        </VAlert>
      </VCardText>
    </VCard>
  </VContainer>
</template>
