export type RecipeTarget = 'opencode' | 'continue' | 'cline' | 'open_webui' | 'generic';

export const SAFE_8GB_GPU_MAX_TOKENS = 1024;

export interface RecipeInput {
  endpointUrl: string;
  apiKey: string;
  model: string;
  maxTokens?: number | null;
}

export interface GeneratedRecipe {
  format: 'json' | 'yaml' | 'text' | 'bash';
  content: string;
  effectiveMaxTokens: number;
}

function stripLineBreaks(value: string): string {
  return value.replace(/[\r\n]+/g, '');
}

function normalizeEndpoint(raw: string): string {
  return stripLineBreaks(raw).trim().replace(/\/+$/, '');
}

function sanitizeYamlSingleQuoted(value: string): string {
  return stripLineBreaks(value).replace(/'/g, "''");
}

function sanitizeShellSingleQuoted(value: string): string {
  return value.replace(/'/g, "'\\''");
}

/**
 * Generates copyable client configuration recipes pre-configured with a safe `max_tokens` ceiling
 * suitable for 8 GB VRAM GPUs when no explicit agent cap is configured.
 */
export function generateAgentRecipe(target: RecipeTarget, input: RecipeInput): GeneratedRecipe {
  const baseURL = normalizeEndpoint(input.endpointUrl) || 'http://127.0.0.1:4667/v1';
  const apiKey = stripLineBreaks(input.apiKey).trim() || 'spdr-YOUR-AGENT-KEY';
  const model = stripLineBreaks(input.model).trim() || 'auto';
  const effectiveMaxTokens =
    input.maxTokens && Number.isFinite(input.maxTokens) && input.maxTokens > 0
      ? Math.floor(input.maxTokens)
      : SAFE_8GB_GPU_MAX_TOKENS;

  switch (target) {
    case 'opencode': {
      const payload = {
        $schema: 'https://opencode.ai/config.json',
        provider: {
          speedia: {
            npm: '@ai-sdk/openai-compatible',
            name: 'SpeedIA Router (Local LAN)',
            options: {
              baseURL,
              apiKey,
            },
            models: {
              [model]: {
                name: `SpeedIA ${model}`,
                limit: {
                  output: effectiveMaxTokens,
                },
              },
            },
          },
        },
      };
      return {
        format: 'json',
        content: JSON.stringify(payload, null, 2),
        effectiveMaxTokens,
      };
    }
    case 'continue': {
      const content = [
        'name: SpeedIA Router',
        'version: 1.0.0',
        'schema: v1',
        'models:',
        `  - name: 'SpeedIA (${sanitizeYamlSingleQuoted(model)})'`,
        '    provider: openai',
        `    model: '${sanitizeYamlSingleQuoted(model)}'`,
        `    apiBase: '${sanitizeYamlSingleQuoted(baseURL)}'`,
        `    apiKey: '${sanitizeYamlSingleQuoted(apiKey)}'`,
        '    defaultCompletionOptions:',
        `      maxTokens: ${effectiveMaxTokens}`,
      ].join('\n');
      return {
        format: 'yaml',
        content,
        effectiveMaxTokens,
      };
    }
    case 'cline': {
      const payload = {
        apiProvider: 'openai',
        openAiBaseUrl: baseURL,
        openAiApiKey: apiKey,
        openAiModelId: model,
        maxTokens: effectiveMaxTokens,
      };
      return {
        format: 'json',
        content: JSON.stringify(payload, null, 2),
        effectiveMaxTokens,
      };
    }
    case 'open_webui': {
      const content = [
        `OPENAI_API_BASE_URL=${baseURL}`,
        `OPENAI_API_KEY=${apiKey}`,
        `DEFAULT_MODEL=${model}`,
        `# Recommended max_tokens parameter in chat settings (8 GB GPU safe):`,
        `MAX_TOKENS=${effectiveMaxTokens}`,
      ].join('\n');
      return {
        format: 'text',
        content,
        effectiveMaxTokens,
      };
    }
    case 'generic': {
      const escapedKey = sanitizeShellSingleQuoted(apiKey);
      const escapedBase = sanitizeShellSingleQuoted(baseURL);
      const bodyJson = JSON.stringify({
        model,
        max_tokens: effectiveMaxTokens,
        messages: [{ role: 'user', content: 'Hello' }],
      });
      const escapedBody = sanitizeShellSingleQuoted(bodyJson);
      const content = [
        `export OPENAI_BASE_URL='${escapedBase}'`,
        `export OPENAI_API_KEY='${escapedKey}'`,
        '',
        `curl -sS '${escapedBase}/chat/completions' \\`,
        `  -H 'Authorization: Bearer ${escapedKey}' \\`,
        `  -H 'Content-Type: application/json' \\`,
        `  -d '${escapedBody}'`,
      ].join('\n');
      return {
        format: 'bash',
        content,
        effectiveMaxTokens,
      };
    }
  }
}
