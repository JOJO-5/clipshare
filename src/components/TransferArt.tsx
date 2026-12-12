import {
  FileExcelOutlined, FileImageOutlined, FileOutlined, FilePdfOutlined,
  FileWordOutlined, FileZipOutlined, FolderOpenOutlined,
} from '@ant-design/icons'

export function FileGlyph({ name, folder }: { name: string; folder?: boolean }) {
  const Icon = folder ? FolderOpenOutlined
    : /\.(xlsx?|csv)$/i.test(name) ? FileExcelOutlined
    : /\.docx?$/i.test(name) ? FileWordOutlined
    : /\.pdf$/i.test(name) ? FilePdfOutlined
    : /\.(png|jpe?g|gif|webp|bmp)$/i.test(name) ? FileImageOutlined
    : /\.(zip|7z|rar|tar|gz)$/i.test(name) ? FileZipOutlined : FileOutlined
  return <Icon className="file-glyph" aria-hidden="true" />
}

export function GlassFolder() {
  return (
    <span className="glass-folder" aria-hidden="true">
      <i className="folder-back" />
      <i className="folder-sheet" />
      <i className="folder-front" />
    </span>
  )
}
