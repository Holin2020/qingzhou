import zipfile,os,docx,openpyxl,pptx
from xml.etree import ElementTree as ET
d=r'C:/Users/holin/Documents/deepseek-harness/workbuddy-workspace/projects/qingzhou/t/v27-office-samples'
for f in ['sample.docx','sample.xlsx','sample.pptx']:
 p=os.path.join(d,f); z=zipfile.ZipFile(p); bad=z.testzip(); assert bad is None, bad
 for n in z.namelist():
  if n.endswith('.xml') or n.endswith('.rels'): ET.fromstring(z.read(n))
 print(f,'zip+xml OK entries',len(z.namelist()),'bytes',os.path.getsize(p))
doc=docx.Document(os.path.join(d,'sample.docx')); print('docx paras',len(doc.paragraphs),'tables',len(doc.tables),'images',len(doc.inline_shapes),'texts',[x.text for x in doc.paragraphs[:8]],'style names',[x.style.name for x in doc.paragraphs[:4]])
assert any('编辑追加' in x.text for x in doc.paragraphs); assert len(doc.tables)==1 and doc.tables[0].cell(0,0).text=='列A'; assert len(doc.inline_shapes)==1
wb=openpyxl.load_workbook(os.path.join(d,'sample.xlsx')); print('xlsx sheets',wb.sheetnames)
ws=wb['数据']; print('cells',[(c.coordinate,c.value,c.number_format) for row in ws.iter_rows(min_row=1,max_row=3) for c in row]); assert ws['B2'].value==15; assert ws['B3'].value=='=SUM(B2:B2)'; assert '0.00%' in ws['C2'].number_format; assert wb['总结']['A2'].value=='通过'
prs=pptx.Presentation(os.path.join(d,'sample.pptx')); print('pptx slides',len(prs.slides),'size',prs.slide_width,prs.slide_height)
texts=[]
for i,sl in enumerate(prs.slides):
 t=[]
 for sh in sl.shapes:
  if sh.has_text_frame: t.append(sh.text_frame.text)
  if sh.has_table: t.append('TABLE:'+str([[c.text for c in r.cells] for r in sh.table.rows]))
  if sh.shape_type==13: t.append('PICTURE')
 texts.append(t); print('slide',i+1,t)
assert any('轻舟 Office' in x for x in texts[0]); assert any('函数与表格' in x for x in texts[1]); assert any('TABLE:' in x and 'docx' in x for x in texts[1]); assert any('追加页' in x for x in texts[2]); assert any('PICTURE' in x for x in texts[1])
print('PYTHON OFFICE VALIDATION PASS')
