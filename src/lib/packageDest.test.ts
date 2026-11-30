import { describe, expect, it } from 'vitest';
import { previewPackageDir } from './packageDest';

describe('previewPackageDir', () => {
  it('appends the package name when the folder option is on', () => {
    expect(previewPackageDir('/home/u/Downloads', '星降る図書館の司書', true)).toBe('/home/u/Downloads/星降る図書館の司書');
    expect(previewPackageDir('/home/u/Downloads/', ' Name ', true)).toBe('/home/u/Downloads/Name');
  });
  it('uses the Windows separator for a Windows path', () => {
    expect(previewPackageDir('D:\\Books', 'Name', true)).toBe('D:\\Books\\Name');
  });
  it('is the destination itself when off, or when the name or destination is empty', () => {
    expect(previewPackageDir('/d', 'Name', false)).toBe('/d');
    expect(previewPackageDir('/d', '  ', true)).toBe('/d');
    expect(previewPackageDir('', 'Name', true)).toBe('');
  });
});
