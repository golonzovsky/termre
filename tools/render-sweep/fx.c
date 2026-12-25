#include <mupdf/fitz.h>
#include <mupdf/pdf.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
static void save(fz_context*ctx,const char*path,fz_buffer*b){unsigned char*d;size_t n=fz_buffer_storage(ctx,b,&d);FILE*f=fopen(path,"wb");fwrite(d,1,n,f);fclose(f);}
int main(int argc,char**argv){fz_context*ctx=fz_new_context(NULL,NULL,FZ_STORE_DEFAULT);fz_register_document_handlers(ctx);
 pdf_document*doc=pdf_open_document(ctx,argv[1]);int pn=atoi(argv[2])-1;const char*mode=argv[3];const char*out=argv[4];char path[1024];
 pdf_obj*page=pdf_lookup_page_obj(ctx,doc,pn);pdf_obj*res=pdf_dict_get_inheritable(ctx,page,PDF_NAME(Resources));
 if(!strcmp(mode,"t1")){pdf_obj*fonts=pdf_dict_get(ctx,res,PDF_NAME(Font));int k=0;
  for(int i=0;i<pdf_dict_len(ctx,fonts);i++){pdf_obj*f=pdf_dict_get_val(ctx,fonts,i);pdf_obj*fd=pdf_dict_get(ctx,f,PDF_NAME(FontDescriptor));pdf_obj*ff=pdf_dict_get(ctx,fd,PDF_NAME(FontFile));
   if(!ff){printf("font %s: no FontFile (base=%s sub=%s ff2=%d ff3=%d)\n",pdf_to_name(ctx,pdf_dict_get_key(ctx,fonts,i)),pdf_to_name(ctx,pdf_dict_get(ctx,f,PDF_NAME(BaseFont))),pdf_to_name(ctx,pdf_dict_get(ctx,f,PDF_NAME(Subtype))),pdf_dict_get(ctx,fd,PDF_NAME(FontFile2))!=NULL,pdf_dict_get(ctx,fd,PDF_NAME(FontFile3))!=NULL);continue;}
   fz_buffer*b=pdf_load_stream(ctx,ff);snprintf(path,sizeof path,"%s/font%d.t1",out,k);save(ctx,path,b);
   printf("font%d.t1 base=%s Length1=%d Length2=%d Length3=%d enc=",k,pdf_to_name(ctx,pdf_dict_get(ctx,f,PDF_NAME(BaseFont))),pdf_to_int(ctx,pdf_dict_get(ctx,ff,PDF_NAME(Length1))),pdf_to_int(ctx,pdf_dict_get(ctx,ff,PDF_NAME(Length2))),pdf_to_int(ctx,pdf_dict_get(ctx,ff,PDF_NAME(Length3))));
   pdf_print_obj(ctx,fz_stdout(ctx),pdf_resolve_indirect(ctx,pdf_dict_get(ctx,f,PDF_NAME(Encoding))),1,0);printf("\n");fz_flush_output(ctx,fz_stdout(ctx));k++;}}
 else{pdf_obj*xo=pdf_dict_get(ctx,res,PDF_NAME(XObject));int k=0;
  for(int i=0;i<pdf_dict_len(ctx,xo);i++){pdf_obj*x=pdf_dict_get_val(ctx,xo,i);if(!pdf_name_eq(ctx,pdf_dict_get(ctx,x,PDF_NAME(Subtype)),PDF_NAME(Image)))continue;
   fz_buffer*raw=pdf_load_raw_stream(ctx,x);snprintf(path,sizeof path,"%s/img%d.raw",out,k);save(ctx,path,raw);
   pdf_obj*parms=pdf_dict_get(ctx,x,PDF_NAME(DecodeParms));pdf_obj*g=pdf_dict_get(ctx,parms,PDF_NAME(JBIG2Globals));
   if(g){fz_buffer*gb=pdf_load_stream(ctx,g);snprintf(path,sizeof path,"%s/img%d.globals",out,k);save(ctx,path,gb);}
   fz_image*im=pdf_load_image(ctx,doc,x);fz_pixmap*pm=fz_get_pixmap_from_image(ctx,im,NULL,NULL,NULL,NULL);
   snprintf(path,sizeof path,"%s/img%d.pgm",out,k);FILE*f=fopen(path,"wb");fprintf(f,"P5\n%d %d\n255\n",pm->w,pm->h);for(int y=0;y<pm->h;y++)for(int xx=0;xx<pm->w;xx++)fputc(pm->samples[(size_t)y*pm->stride+xx*pm->n],f);fclose(f);
   printf("img%d w=%d h=%d n=%d dict=",k,pm->w,pm->h,pm->n);pdf_print_obj(ctx,fz_stdout(ctx),pdf_resolve_indirect(ctx,x),1,0);printf("\n");fz_flush_output(ctx,fz_stdout(ctx));k++;}}
 return 0;}
