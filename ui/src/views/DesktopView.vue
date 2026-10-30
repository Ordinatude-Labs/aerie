<script setup lang="ts">
import { computed } from 'vue'
import { useRoute } from 'vue-router'
import { VContainer } from 'vuetify/components'
import DesktopPanel from '../desktop/DesktopPanel.vue'

const route = useRoute()

const session = computed<string>(() =>
  typeof route.params.session === 'string' ? route.params.session : '',
)
</script>

<template>
  <VContainer>
    <DesktopPanel
      :machine="session"
      :session="session"
    />
  </VContainer>
</template>
