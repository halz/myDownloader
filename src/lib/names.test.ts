import { describe, expect, it } from 'vitest';
import { derivePackageName, derivePackageNameFromLinks } from './names';

describe('derivePackageName', () => {
  it('drops the extension', () => {
    expect(derivePackageName('photo.jpg')).toBe('photo');
    expect(derivePackageName('My.Movie.2020.mkv')).toBe('My.Movie.2020');
  });
  it('drops split-archive suffixes', () => {
    expect(derivePackageName('movie.part01.rar')).toBe('movie');
    expect(derivePackageName('Movie_Name.part1.rar')).toBe('Movie_Name');
    expect(derivePackageName('data.7z.001')).toBe('data');
    expect(derivePackageName('data.zip.002')).toBe('data');
    expect(derivePackageName('old.r00')).toBe('old');
  });
  it('keeps names without an extension and handles empties', () => {
    expect(derivePackageName('README')).toBe('README');
    expect(derivePackageName('')).toBe('');
    expect(derivePackageName(null)).toBe('');
    expect(derivePackageName('.rar')).toBe('.rar');
  });
  it('uses the first usable link name', () => {
    expect(derivePackageNameFromLinks([{ name: null }, { name: 'a.part1.rar' }, { name: 'b.rar' }])).toBe('a');
    expect(derivePackageNameFromLinks([], 'fallback')).toBe('fallback');
  });
});
