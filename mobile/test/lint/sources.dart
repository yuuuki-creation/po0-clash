import 'dart:io';

const sourceRoots = ['lib'];
const uiSourceRoots = [...sourceRoots, 'plugins/prism_ui/lib'];

List<FileSystemEntity> sourceEntities([List<String> roots = sourceRoots]) => [
  for (final root in roots) ...Directory(root).listSync(recursive: true),
];
