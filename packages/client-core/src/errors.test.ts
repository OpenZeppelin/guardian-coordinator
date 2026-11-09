import { describe, expect, it } from 'vitest';

import { parseErrorBody } from './errors.js';

const normalize = (raw: string) => (raw === 'known' ? 'known' : null);

describe('parseErrorBody', () => {
  it('reads code, message and meta', () => {
    const body = '{"code":"known","message":"m","meta":{"retryable":false}}';
    expect(parseErrorBody(400, 'Bad Request', body, normalize, 'fallback')).toEqual({
      status: 400,
      statusText: 'Bad Request',
      code: 'known',
      rawCode: 'known',
      message: 'm',
      meta: { retryable: false },
      body,
    });
  });

  it('keeps an unknown raw code with a null code', () => {
    const fields = parseErrorBody(400, '', '{"code":"other"}', normalize, 'fallback');
    expect(fields.code).toBeNull();
    expect(fields.rawCode).toBe('other');
    expect(fields.message).toBe('fallback');
    expect(fields.meta).toEqual({});
  });

  it('accepts bodies that are not error objects', () => {
    for (const body of ['', 'oops', 'null', '[1]', '{"meta":[1],"code":3}']) {
      const fields = parseErrorBody(502, '', body, normalize, 'fallback');
      expect(fields.code).toBeNull();
      expect(fields.rawCode).toBeNull();
      expect(fields.meta).toEqual({});
      expect(fields.body).toBe(body);
    }
  });
});
